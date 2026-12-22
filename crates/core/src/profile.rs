use crate::{Catalog, read_text, user_home};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs,
    net::TcpListener,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    Work,
    Alpine,
    Disk,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Document {
    pub engine: Engine,
    pub data: Value,
    #[serde(default)]
    pub revision: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Preset {
    pub id: &'static str,
    pub label: &'static str,
    pub host: Option<&'static str>,
    pub engine: Engine,
    #[serde(skip)]
    source: &'static str,
}

macro_rules! work {
    ($id:literal, $label:literal, $host:expr) => {
        Preset {
            id: $id,
            label: $label,
            host: $host,
            engine: Engine::Work,
            source: include_str!(concat!("../../../runtime/profiles/", $id, ".json")),
        }
    };
}

pub const PRESETS: &[Preset] = &[
    work!("ubuntu", "Ubuntu Server", None),
    work!("windows", "Windows", None),
    work!(
        "ubuntu-virgl-whpx",
        "Ubuntu Desktop · VirGL",
        Some("windows")
    ),
    work!("macos-kvm", "macOS · KVM", Some("linux")),
    work!("macos-reims-whpx", "macOS · Reims", Some("windows")),
    Preset {
        id: "alpine",
        label: "Alpine Docker",
        host: None,
        engine: Engine::Alpine,
        source: include_str!("../../../runtime/profiles/dev.profile"),
    },
    Preset {
        id: "disk",
        label: "QEMU · QCOW2 / RAW",
        host: None,
        engine: Engine::Disk,
        source: "",
    },
];

/// Configured TCP forwarding, independent of whether the backend is running.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AlpineNetwork {
    pub testcontainers_start: u16,
    pub testcontainers_end: u16,
    pub forwards: Vec<(u16, u16)>,
}

#[derive(Clone, Debug)]
pub(crate) struct Profile {
    pub id: String,
    pub name: String,
    pub os: String,
    pub home: PathBuf,
    pub engine: Engine,
    pub cpus: u32,
    pub memory: u32,
    pub graphical: bool,
    pub ssh: Option<u16>,
    pub qmp: Option<u16>,
    pub service: Option<u16>,
    pub alpine_network: Option<AlpineNetwork>,
    pub disk_size: Option<String>,
    pub accelerator: Option<String>,
    pub warnings: Vec<String>,
}

pub(crate) fn digest(data: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(data))
}

pub(crate) fn identifier(path: &Path) -> String {
    let name = path.to_string_lossy();
    let text = if cfg!(windows) {
        name.replace('/', "\\").to_lowercase()
    } else {
        name.into_owned()
    };
    digest(text)[..24].into()
}

pub(crate) fn registry_home(path: &Path) -> Result<PathBuf> {
    ensure!(path.is_absolute(), "Expected absolute registry directory");
    resolve(
        path.to_str().context("Invalid registry directory")?,
        Path::new(""),
    )
}

// Match normcase(realpath(state_dir)) for legacy records, even before installation.
pub(crate) fn resolve(path: &str, base: &Path) -> Result<PathBuf> {
    ensure!(
        !path.trim().is_empty() && !path.contains('\0'),
        "Invalid empty path"
    );
    let value = match path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
        Some(tail) => user_home()?.join(tail),
        None => base.join(path),
    };
    let mut out = PathBuf::new();
    for c in std::path::absolute(value)?.components() {
        if c == std::path::Component::ParentDir {
            out.pop();
        } else {
            out.push(c);
            if out.try_exists()? {
                out = dunce::canonicalize(&out)?;
            }
        }
    }
    Ok(out)
}

fn field<'a>(data: &'a Value, key: &str) -> Result<&'a str> {
    data[key]
        .as_str()
        .filter(|s| !s.trim().is_empty() && !s.contains('\0'))
        .with_context(|| format!("Missing or invalid {key}"))
}

fn number(data: &Value, key: &str, min: u32, max: u32) -> Result<u32> {
    data[key]
        .as_u64()
        .and_then(|x| u32::try_from(x).ok())
        .filter(|value| (min..=max).contains(value))
        .with_context(|| format!("{key} must be an integer in {min}..{max}"))
}

fn name_check(name: &str, alpine: bool) -> Result<()> {
    ensure!(
        name.as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
            && name.len() <= 96
            && !name.ends_with('.')
            && name.chars().all(|c| c.is_ascii_alphanumeric()
                || matches!(c, '_' | '-')
                || (alpine && c == '.')),
        "Use a simple name with letters, digits, - or _"
    );
    if cfg!(windows) {
        let stem = name.split('.').next().unwrap_or_default().to_uppercase();
        ensure!(
            !matches!(stem.as_str(), "CON" | "NUL" | "PRN" | "AUX")
                && !((stem.starts_with("COM") || stem.starts_with("LPT"))
                    && stem.len() == 4
                    && stem.as_bytes()[3].is_ascii_digit()),
            "Reserved Windows name"
        );
    }
    Ok(())
}

const ALPINE_KEYS: &str = "VM_NAME VM_ACCELERATOR VM_MEMORY VM_CPUS VM_DISK_SIZE SSH_PORT SSH_HOST
DOCKER_DAEMON_PORT GVPROXY_QEMU_PORT GVPROXY_API_PORT PORT_FORWARD TESTCONTAINERS_PORT_START
TESTCONTAINERS_PORT_END TESTCONTAINERS_PULL_PAUSE_TIMEOUT TESTCONTAINERS_PULL_TIMEOUT
TESTCONTAINERS_RESOURCE_METRICS TESTCONTAINERS_RESOURCE_METRICS_INTERVAL ALPINE_BRANCH
ALPINE_MIRROR_BASE ALPINE_IMAGE_URL ALPINE_IMAGE_NAME PRELOAD_IMAGES INSTALL_TIMEOUT BOOT_TIMEOUT VERIFY_EXISTING FORCE TIMEOUT";

fn alpine_value(key: &str, value: &str) -> Result<()> {
    ensure!(
        ALPINE_KEYS.split_whitespace().any(|k| k == key)
            && !value.contains(['\r', '\n', '\0', '\x60'])
            && !value.contains("$(")
            && !value.contains("$\x7b"),
        "Unsupported Alpine key or shell syntax"
    );
    ensure!(
        key != "FORCE" || matches!(value, "false" | "0" | ""),
        "Remove FORCE before importing"
    );
    Ok(())
}

fn alpine(text: &str) -> Result<Value> {
    let mut data = json!({});
    for line in text
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'))
    {
        let (key, value) = line
            .split_once('=')
            .context("Expected a KEY=value profile")?;
        alpine_value(key, value)?;
        ensure!(data.get(key).is_none(), "Duplicate Alpine key {key}");
        data[key] = json!(value);
    }
    Ok(data)
}

impl Document {
    pub fn load(path: &Path) -> Result<Self> {
        let text = read_text(path)?;
        let mut result = if text.trim_start().starts_with('{') {
            let data: Value = serde_json::from_str(&text)?;
            let engine = if data["os"] == "disk" {
                Engine::Disk
            } else {
                Engine::Work
            };
            Document {
                engine,
                data,
                revision: None,
            }
        } else {
            Document {
                engine: Engine::Alpine,
                data: alpine(&text)?,
                revision: None,
            }
        };
        result.normalize(path.parent().context("Missing source directory")?)?;
        Ok(result)
    }

    pub(crate) fn normalize(&mut self, base: &Path) -> Result<()> {
        let d = &mut self.data;
        ensure!(d.is_object(), "Expected a configuration object");
        if self.engine != Engine::Alpine {
            for name in ["qemu", "qemu_img"] {
                if let Some(v) = d.get_mut(name) {
                    let program = v.as_str().context("Expected executable name")?;
                    if Path::new(program).components().count() > 1 {
                        *v = json!(resolve(program, base)?);
                    }
                }
            }
            for key in [
                "/state_dir",
                "/base_image",
                "/installer_iso",
                "/access_key",
                "/seed_dir",
                "/appium/runtime_archive",
                "/desktop_helper/path",
                "/macos/bootstrap_package",
                "/disk_image",
            ] {
                if let Some(v) = d.pointer_mut(key) {
                    *v = json!(resolve(v.as_str().context("Expected a file path")?, base)?);
                }
            }
        }
        Ok(())
    }

    pub fn text(&self) -> Result<String> {
        if self.engine != Engine::Alpine {
            return Ok(serde_json::to_string_pretty(&self.data)? + "\n");
        }
        let mut text = String::new();
        for (key, value) in self.data.as_object().context("Expected Alpine settings")? {
            let value = value.as_str().context("Use strings for Alpine values")?;
            alpine_value(key, value)?;
            text.push_str(&format!("{key}={value}\n"));
        }
        Ok(text)
    }
}

pub fn checksum(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path)?;
    ensure!(file.metadata()?.is_file(), "Select a file");
    let mut sha = Sha256::new();
    std::io::copy(&mut file, &mut sha)?;
    Ok(format!("{:x}", sha.finalize()))
}

impl Catalog {
    pub fn draft(&self, preset: &str, name: &str) -> Result<Document> {
        let preset = PRESETS
            .iter()
            .find(|p| p.id == preset)
            .context("Unknown preset")?;
        name_check(name, preset.engine == Engine::Alpine)?;
        let mut taken = self.reserved_ports()?;
        let mut port = |start: u16| -> Result<u16> {
            (start..=65535)
                .find(|p| {
                    !taken.contains(p)
                        && TcpListener::bind(("127.0.0.1", *p)).is_ok()
                        && taken.insert(*p)
                })
                .context("No free local port")
        };
        let data = match preset.engine {
            Engine::Disk => {
                json!({"name":name,"os":"disk","memory":2048,"cpus":2,"disk_size":"32G",
                "accelerator":"tcg","format":"qcow2","graphical":true})
            }
            Engine::Alpine => {
                let mut d = alpine(preset.source)?;
                d["VM_NAME"] = json!(name);
                for (key, start) in [
                    ("SSH_PORT", 2222),
                    ("DOCKER_DAEMON_PORT", 2375),
                    ("GVPROXY_QEMU_PORT", 19200),
                    ("GVPROXY_API_PORT", 19201),
                ] {
                    d[key] = json!(port(start)?.to_string());
                }
                d
            }
            Engine::Work => {
                let mut d: Value = serde_json::from_str(preset.source)?;
                d["name"] = json!(name);
                d["state_dir"] = json!(self.root.join("machines").join(name));
                d["ssh_port"] = json!(port(2230)?);
                if d["graphical"] == true {
                    d["qmp_port"] = json!(port(2240)?);
                }
                d.as_object_mut()
                    .context("Invalid preset")?
                    .remove("appium");
                if cfg!(target_os = "linux") && preset.host.is_none() {
                    d["qemu_runtime"] = json!("system");
                    d["qemu_args"] = json!(["-accel", "kvm", "-cpu", "host"]);
                }
                d
            }
        };
        Ok(Document {
            engine: preset.engine,
            data,
            revision: None,
        })
    }

    pub(crate) fn parse(&self, doc: &Document) -> Result<Profile> {
        let d = &doc.data;
        let engine = doc.engine;
        let alpine = engine == Engine::Alpine;
        let name = field(d, if alpine { "VM_NAME" } else { "name" })?.to_owned();
        name_check(&name, alpine)?;
        let mut p = Profile {
            name: name.clone(),
            engine,
            home: PathBuf::new(),
            id: String::new(),
            os: String::new(),
            cpus: 4,
            memory: 4096,
            graphical: false,
            ssh: None,
            qmp: None,
            service: None,
            alpine_network: None,
            accelerator: None,
            disk_size: None,
            warnings: vec![],
        };
        if alpine {
            doc.text()?;
            let n = |k: &str, max: u32| -> Result<u32> {
                field(d, k)?
                    .parse()
                    .ok()
                    .filter(|v| (1..=max).contains(v))
                    .with_context(|| format!("Invalid {k}"))
            };
            p.os = "alpine".into();
            // Explicit catalogs can carry a Windows short path, unlike Catalog::open.
            p.home = registry_home(&self.alpine)?.join("vms").join(&name);
            p.cpus = n("VM_CPUS", 1024)?;
            p.memory = n("VM_MEMORY", 1048576)?;
            p.ssh = Some(n("SSH_PORT", 65535)? as u16);
            p.service = Some(n("DOCKER_DAEMON_PORT", 65535)? as u16);
            p.disk_size = Some(field(d, "VM_DISK_SIZE")?.into());
            p.accelerator = Some(d["VM_ACCELERATOR"].as_str().unwrap_or("auto").to_owned());
            ensure!(
                matches!(
                    p.accelerator.as_deref(),
                    Some("auto" | "whpx" | "kvm" | "tcg")
                ),
                "Invalid Alpine accelerator"
            );
            let mut reserved: HashSet<u16> = [p.ssh, p.service].into_iter().flatten().collect();
            for (key, default) in [("GVPROXY_API_PORT", 19201), ("GVPROXY_QEMU_PORT", 19200)] {
                let v = if d.get(key).is_some() {
                    n(key, 65535)? as u16
                } else {
                    default
                };
                ensure!(reserved.insert(v), "Conflicting gvproxy port {v}");
            }
            let mut forwards = Vec::new();
            for rule in d["PORT_FORWARD"]
                .as_str()
                .unwrap_or("")
                .split(',')
                .filter(|s| !s.is_empty())
            {
                let (from, to) = rule.split_once(':').context("Use host:guest port pairs")?;
                let from = from.parse::<u16>().context("Invalid forwarded port")?;
                let to = to.parse::<u16>().context("Invalid forwarded port")?;
                ensure!(
                    from != 0 && to > 0 && reserved.insert(from),
                    "Invalid or repeated forwarded port {from}"
                );
                forwards.push((from, to));
            }
            let start = n("TESTCONTAINERS_PORT_START", 65535)?;
            let end = if d["TESTCONTAINERS_PORT_END"] == "auto" {
                start + 127
            } else {
                n("TESTCONTAINERS_PORT_END", 65535)?
            };
            ensure!(
                reserved
                    .iter()
                    .all(|v| !(start..=end).contains(&u32::from(*v))),
                "Testcontainers range overlaps a service port"
            );
            ensure!(
                start <= end && end <= 65535,
                "Invalid Testcontainers port range"
            );
            p.alpine_network = Some(AlpineNetwork {
                testcontainers_start: start as u16,
                testcontainers_end: end as u16,
                forwards,
            });
        } else {
            p.os = field(d, "os")?.to_owned();
            if d.get("cpus").is_some() {
                p.cpus = number(d, "cpus", 1, 1024)?;
            }
            if d.get("memory").is_some() {
                p.memory = number(d, "memory", 512, 1048576)?;
            }
            if d.get("timeout").is_some() {
                number(d, "timeout", 1, 86400)?;
            }
            p.disk_size = Some(
                if d.get("disk_size").is_some() {
                    field(d, "disk_size")?
                } else {
                    "64G"
                }
                .into(),
            );
            p.graphical = match d.get("graphical") {
                None => matches!(p.os.as_str(), "windows" | "macos" | "disk"),
                Some(v) => v.as_bool().context("graphical must be a boolean")?,
            };
            if engine == Engine::Disk {
                ensure!(
                    p.os == "disk" && p.graphical,
                    "Disk profiles require a graphical display"
                );
                ensure!(
                    matches!(field(d, "accelerator")?, "tcg" | "whpx" | "kvm" | "hvf"),
                    "Invalid accelerator"
                );
                ensure!(
                    matches!(field(d, "format")?, "qcow2" | "raw"),
                    "Expected qcow2 or raw"
                );
                if d.get("mac_address").is_some() {
                    let mac = field(d, "mac_address")?;
                    ensure!(
                        mac.len() == 17
                            && mac
                                .split(':')
                                .all(|s| s.len() == 2 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                            && u8::from_str_radix(&mac[..2], 16)? & 1 == 0
                            && mac != "00:00:00:00:00:00",
                        "Expected a nonzero unicast MAC address"
                    );
                }
                p.home = self.root.join("disks").join(&name);
                p.accelerator = Some(field(d, "accelerator")?.into());
                for key in ["disk_image", "installer_iso"] {
                    if d.get(key).is_some() && !Path::new(field(d, key)?).is_file() {
                        p.warnings.push(format!("文件不存在 · {key}"));
                    }
                }
                if d.get("disk_image").is_none()
                    && d.get("installer_iso").is_none()
                    && !p.home.join("disk.qcow2").exists()
                {
                    p.warnings.push("未指定镜像，将从空白磁盘启动。".into());
                }
            } else {
                p.work_settings(d)?;
            }
        }
        let size = p
            .disk_size
            .as_deref()
            .and_then(|s| s.strip_suffix(['G', 'M']))
            .unwrap_or("");
        ensure!(
            size.bytes().all(|b| b.is_ascii_digit())
                && !size.starts_with('0')
                && size.parse::<u64>().is_ok(),
            "Disk size must be a positive integer followed by G or M"
        );
        let mut ports = HashSet::new();
        for v in [p.ssh, p.qmp, p.service].into_iter().flatten() {
            ensure!(ports.insert(v), "Port {v} is used twice");
        }
        p.id = identifier(&p.home);
        Ok(p)
    }
}

impl Profile {
    fn work_settings(&mut self, d: &Value) -> Result<()> {
        ensure!(
            matches!(self.os.as_str(), "ubuntu" | "windows" | "macos" | "custom"),
            "Unsupported guest OS"
        );
        ensure!(
            d.get("arch").is_none() || d["arch"] == "x86_64",
            "Expected arch=x86_64"
        );
        let runtime = match d.get("qemu_runtime") {
            None => "system",
            Some(_) => field(d, "qemu_runtime")?,
        };
        ensure!(
            matches!(
                runtime,
                "system" | "whpx-reset" | "reims-whpx" | "virgl-whpx"
            ),
            "Unknown QEMU runtime"
        );
        ensure!(
            runtime != "reims-whpx" || self.os == "macos",
            "Reims requires macOS"
        );
        ensure!(
            runtime != "virgl-whpx" || (self.os == "ubuntu" && self.graphical),
            "VirGL requires graphical Ubuntu"
        );
        if self.os == "custom" {
            field(d, "seed_dir")?;
            for key in ["acceptance", "install_args"] {
                ensure!(
                    d[key].as_array().is_some_and(|a| !a.is_empty()),
                    "Custom profiles require {key}"
                );
            }
        }
        if self.os == "macos" {
            for key in [
                "installer_app",
                "target_disk",
                "bootstrap_package",
                "tesseract",
            ] {
                field(&d["macos"], key)?;
            }
            ensure!(
                d["hardware_args"].as_array().is_some_and(|a| !a.is_empty()),
                "macOS requires hardware_args"
            );
        }
        self.home = PathBuf::from(field(d, "state_dir")?);
        ensure!(
            self.home.is_absolute() && self.home.parent().is_some(),
            "Expected a dedicated state directory"
        );
        self.ssh = Some(number(d, "ssh_port", 1, 65535)? as u16);
        if self.graphical || self.os == "macos" {
            self.qmp = Some(number(d, "qmp_port", 1024, 65535)? as u16);
        }
        if let Some(appium) = d.get("appium") {
            self.service = Some(number(appium, "host_port", 1024, 65535)? as u16);
            field(appium, "runtime_archive")?;
            field(appium, "sha256")?;
        }
        ensure!(
            d.get("base_image").is_none() || d.get("installer_iso").is_none(),
            "Choose one installation medium"
        );
        let installed = self.home.join("disk.qcow2").is_file();
        let key = field(d, "access_key")?;
        if !Path::new(key).is_file() {
            self.warnings.push("未找到 SSH 密钥。".into());
        }
        if self.os != "custom" {
            let medium = field(
                d,
                if self.os == "ubuntu" {
                    "base_image"
                } else {
                    "installer_iso"
                },
            )?;
            if !installed {
                if !Path::new(medium).is_file() {
                    self.warnings.push("安装介质尚未就绪。".into());
                }
                if !d["media_sha256"]
                    .as_str()
                    .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                {
                    self.warnings
                        .push("安装前需要提供已核实的 SHA-256。".into());
                }
            }
        }
        for key in ["qemu_args", "install_args", "hardware_args", "acceptance"] {
            if let Some(values) = d.get(key) {
                let args = values
                    .as_array()
                    .with_context(|| format!("Invalid {key}"))?;
                for value in args {
                    let arg = value
                        .as_str()
                        .filter(|v| !v.contains('\0'))
                        .context("Invalid argument")?;
                    ensure!(
                        key == "acceptance"
                            || !arg.starts_with('-')
                            || !matches!(
                                arg.trim_start_matches('-').split('=').next(),
                                Some("qmp" | "qmp-pretty" | "monitor" | "mon" | "daemonize")
                            ),
                        "Reserved QEMU control option"
                    );
                }
                if key == "qemu_args" {
                    self.accelerator = args
                        .windows(2)
                        .find(|w| w[0] == "-accel")
                        .and_then(|w| w[1].as_str())
                        .map(str::to_owned);
                }
            }
        }
        if d.get("acceptance").is_some()
            || d.get("qemu").is_some()
            || d.get("qemu_img").is_some()
            || d.get("hardware_args").is_some()
        {
            self.warnings
                .push("包含自定义程序或硬件参数，仅运行已审查的配置。".into());
        }
        Ok(())
    }
}
pub(crate) fn default_alpine() -> Result<Value> {
    alpine(include_str!("../../../runtime/profiles/dev.profile"))
}
