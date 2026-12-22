//! A launch plan is data. Inspecting one never opens a VM disk, builds a runtime
//! or runs an executable from an imported profile.
use crate::{
    Catalog, Engine, checksum, endpoint,
    hardware::Hardware,
    lease,
    profile::{Profile, digest},
    user_home,
};
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use serde_json::Value;
use std::{
    net::TcpListener,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Serialize, Debug, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Disk,
    Ubuntu,
    Windows,
    UbuntuVirgl,
    MacosKvm,
    MacosReims,
    Custom,
    AlpineDocker,
}

impl Kind {
    pub fn native(self) -> bool {
        matches!(self, Self::Disk | Self::Ubuntu | Self::Windows)
    }
}

impl Profile {
    pub fn kind(&self, d: &Value) -> Kind {
        match self.engine {
            Engine::Disk => Kind::Disk,
            Engine::Alpine => Kind::AlpineDocker,
            Engine::Work => match self.os.as_str() {
                "windows" => Kind::Windows,
                "ubuntu" if d["qemu_runtime"] == "virgl-whpx" => Kind::UbuntuVirgl,
                "ubuntu" => Kind::Ubuntu,
                "macos" if d["qemu_runtime"] == "reims-whpx" => Kind::MacosReims,
                "macos" => Kind::MacosKvm,
                _ => Kind::Custom,
            },
        }
    }
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub runtime: String,
    pub accelerator: Option<String>,
    pub ports: Vec<u16>,
    pub uuid: String,
    pub name: String,
    pub socket: PathBuf,
}

pub fn escape(path: &Path) -> Result<String> {
    Ok(path
        .to_str()
        .context("Expected UTF-8 path")?
        .replace(',', ",,"))
}

pub fn check_ports(ports: impl IntoIterator<Item = u16>) -> Result<()> {
    for port in ports {
        TcpListener::bind(("127.0.0.1", port))
            .with_context(|| crate::Failure::PortUnavailable(port))?;
    }
    Ok(())
}

fn reserve_monitor(args: &mut Vec<String>, socket: &Path) -> Result<()> {
    args.extend([
        "-qmp".into(),
        format!(
            "unix:{},server=on,wait=off",
            escape(&endpoint::reserved(socket)?)?
        ),
    ]);
    Ok(())
}

fn whpx(check: bool) -> Result<PathBuf> {
    let recipe = digest(
        [
            b"qemu-11.1.2-whpx-partition-reset.patch\0".as_slice(),
            include_bytes!("../../../runtime/patches/qemu-11.1.2-whpx-partition-reset.patch"),
            b"qemu-11.1.2-whpx-cet-xsave.patch\0",
            include_bytes!("../../../runtime/patches/qemu-11.1.2-whpx-cet-xsave.patch"),
            include_bytes!("../../../runtime/templates/build-whpx-qemu.sh"),
        ]
        .concat(),
    );
    let root = std::env::var_os("QEMU_PROFILE_WHPX_RUNTIME")
        .map(PathBuf::from)
        .unwrap_or(
            user_home()?
                .join(".cache/me/qemu-whpx")
                .join(format!("11.1.2-{}", &recipe[..16]))
                .join("runtime"),
        );
    ensure!(root.is_absolute(), "WHPX runtime path must be absolute");
    if check {
        ensure!(cfg!(windows), "Managed WHPX requires Windows");
        let manifest: Value = lease::read(&root.join("runtime.json"))
            .context("Prepare the managed WHPX runtime before starting this guest")?;
        ensure!(
            manifest["recipe"] == recipe
                && manifest["sourceSha256"]
                    == "731b5681e4bb18be313231579b8efd0296c5b015fa36dc533874b639ba838016",
            "WHPX runtime recipe mismatch"
        );
        let files = manifest["files"]
            .as_object()
            .context("Invalid WHPX file manifest")?;
        for file in [
            "bin/qemu-system-x86_64.exe",
            "share/qemu/bios-256k.bin",
            "share/qemu/vgabios-stdvga.bin",
        ] {
            ensure!(files.contains_key(file), "Incomplete WHPX runtime");
        }
        let root = dunce::canonicalize(&root)?;
        for (name, expected) in files {
            let path = dunce::canonicalize(root.join(name))?;
            ensure!(
                path.starts_with(&root) && checksum(&path)? == *expected,
                "WHPX runtime verification failed"
            );
        }
    }
    Ok(root)
}

fn strings(d: &Value, key: &str) -> Result<Vec<String>> {
    match d.get(key) {
        None => Ok(vec![]),
        Some(v) => v
            .as_array()
            .context("Expected QEMU argument list")?
            .iter()
            .map(|s| Ok(s.as_str().context("Invalid QEMU argument")?.to_owned()))
            .collect(),
    }
}

fn program(d: &Value, key: &str, default: &str) -> Result<PathBuf> {
    let name = match d.get(key) {
        Some(v) => v.as_str().context("Invalid executable path")?,
        None => default,
    };
    executable(name)?;
    Ok(name.into())
}

pub fn executable(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && !name.contains('\0')
            && !name.to_lowercase().ends_with(".cmd")
            && !name.to_lowercase().ends_with(".bat"),
        "Expected a native executable"
    );
    Ok(())
}
pub fn image_tool(d: &Value) -> Result<PathBuf> {
    program(d, "qemu_img", "qemu-img")
}

impl Plan {
    pub(crate) fn work(p: &Profile, d: &Value, launch: &str, check: bool) -> Result<Self> {
        ensure!(
            p.kind(d).native() && p.engine == Engine::Work,
            "This guest uses the compatibility runtime"
        );
        let runtime = d["qemu_runtime"].as_str().unwrap_or(
            if cfg!(windows) && p.os == "windows" && d.get("qemu").is_none() {
                "whpx-reset"
            } else {
                "system"
            },
        );
        let mut extra = strings(d, "qemu_args")?;
        let executable = match runtime {
            "system" => program(d, "qemu", "qemu-system-x86_64")?,
            "whpx-reset" => {
                let required = ["-accel", "whpx", "-cpu", "Westmere,-vmx,-svm"];
                if d.get("qemu_args").is_none() {
                    extra = required.map(String::from).to_vec();
                }
                ensure!(
                    d.get("qemu").is_none()
                        && extra == required
                        && d["install_reboots"].as_u64().unwrap_or(0) == 0,
                    "Managed WHPX owns the executable and tested CPU arguments"
                );
                let root = whpx(check)?;
                extra.extend([
                    "-L".into(),
                    root.join("share/qemu").to_string_lossy().into_owned(),
                ]);
                root.join("bin/qemu-system-x86_64.exe")
            }
            _ => bail!("Unsupported work guest runtime"),
        };
        let mut hardware = strings(d, "hardware_args")?;
        if hardware.is_empty() {
            hardware = [
                "-drive",
                "file={disk},format=qcow2,if=ide",
                "-netdev",
                "user,id=worknet,hostfwd=tcp:127.0.0.1:{ssh_port}-:22",
                "-device",
                "e1000,netdev=worknet",
            ]
            .map(String::from)
            .to_vec();
        }
        let ssh = p.ssh.context("Missing SSH port")?.to_string();
        let disk = escape(&p.home.join("disk.qcow2"))?;
        let state = escape(&p.home)?;
        for v in &mut hardware {
            *v = v
                .replace("{ssh_port}", &ssh)
                .replace("{disk}", &disk)
                .replace("{state}", &state);
        }
        let hw = Hardware::parse(p, &[hardware.as_slice(), extra.as_slice()].concat(), check)?;
        let socket = endpoint::path(&p.home, launch)?;
        let name = format!("{}-{launch}", p.name);
        let uuid = hw.uuid.unwrap_or(Uuid::parse_str(launch)?).to_string();
        let mut args = vec![
            "-name".into(),
            name.clone(),
            "-m".into(),
            p.memory.to_string(),
            "-smp".into(),
            p.cpus.to_string(),
            "-S".into(),
        ];
        if hw.uuid.is_none() {
            args.extend(["-uuid".into(), uuid.clone()]);
        }
        args.extend(hardware);
        args.extend([
            "-display".into(),
            "none".into(),
            "-serial".into(),
            // The legacy serial file backend consumes a literal path, unlike -drive or -qmp.
            format!("file:{}", p.home.join("console.log").display()),
            "-monitor".into(),
            "none".into(),
            "-qmp".into(),
            format!("unix:{},server=on,wait=off", escape(&socket)?),
        ]);
        args.extend(extra);
        let mut ports = hw.ports;
        if let Some(port) = p.qmp {
            // Keep the loopback capture port for older read-only panels.
            args.extend([
                "-qmp".into(),
                format!("tcp:127.0.0.1:{port},server=on,wait=off"),
            ]);
            ports.push(port);
        }
        if p.os == "ubuntu"
            && lease::exists(&p.home.join("disk-layer.json"))?
            && !lease::exists(&p.home.join("installed.json"))?
        {
            args.extend([
                "-drive".into(),
                format!(
                    "file={},format=raw,media=cdrom,readonly=on,index=3",
                    escape(&p.home.join("seed.iso"))?
                ),
            ]);
        }
        reserve_monitor(&mut args, &socket)?;
        let plan = Self {
            executable,
            args,
            runtime: runtime.into(),
            accelerator: hw.accelerator,
            ports,
            uuid,
            name,
            socket,
        };
        if check {
            plan.preflight()?;
        }
        Ok(plan)
    }

    pub fn preflight(&self) -> Result<()> {
        let output = crate::command(&self.executable)
            .args(["-accel", "help"])
            .output()
            .context("Cannot inspect QEMU accelerators")?;
        ensure!(output.status.success(), "QEMU accelerator probe failed");
        let text = String::from_utf8_lossy(&output.stdout);
        if let Some(accel) = self.accelerator.as_deref() {
            ensure!(
                text.lines().any(|s| s.trim() == accel),
                "QEMU lacks the configured accelerator {accel}"
            );
            if self.runtime == "whpx-reset" {
                ensure!(
                    text.lines().skip(1).map(str::trim).eq(["whpx"]),
                    "Expected a WHPX-only runtime"
                );
            }
        }
        Ok(())
    }

    pub(crate) fn disk(p: &Profile, d: &Value, launch: &str, socket: PathBuf) -> Result<Self> {
        let accel = p.accelerator.clone().context("Missing accelerator")?;
        let mut args = vec![
            "-S".into(),
            "-uuid".into(),
            launch.into(),
            "-name".into(),
            p.name.clone(),
            "-accel".into(),
            accel.clone(),
            "-smp".into(),
            p.cpus.to_string(),
            "-m".into(),
            p.memory.to_string(),
            "-display".into(),
            "none".into(),
            "-monitor".into(),
            "none".into(),
            "-serial".into(),
            "none".into(),
            "-nic".into(),
            match d["mac_address"].as_str() {
                Some(mac) => format!("user,model=e1000,mac={mac}"),
                None => "user,model=e1000".into(),
            },
            "-qmp".into(),
            format!("unix:{},server=on,wait=off", escape(&socket)?),
        ];
        if let Some(iso) = d["installer_iso"].as_str() {
            args.extend([
                "-drive".into(),
                format!(
                    "file={},media=cdrom,format=raw,readonly=on",
                    escape(Path::new(iso))?
                ),
                "-boot".into(),
                "order=c,once=d".into(),
            ]);
        }
        args.extend([
            "-drive".into(),
            format!(
                "file={},format=qcow2,if=ide",
                escape(&p.home.join("disk.qcow2"))?
            ),
        ]);
        reserve_monitor(&mut args, &socket)?;
        Ok(Self {
            executable: "qemu-system-x86_64".into(),
            args,
            runtime: "system".into(),
            accelerator: Some(accel),
            ports: vec![],
            uuid: launch.into(),
            name: p.name.clone(),
            socket,
        })
    }
}

impl Catalog {
    pub fn plan(&self, key: &str) -> Result<Plan> {
        let entry = self.find(key)?;
        let p = &entry.profile;
        let d = entry
            .document
            .context("Import the guest profile first")?
            .data;
        let launch = "0".repeat(32);
        match p.engine {
            Engine::Work => Plan::work(p, &d, &launch, false),
            Engine::Disk => Plan::disk(p, &d, &launch, crate::native::channel(p, &launch)?),
            Engine::Alpine => bail!("Alpine uses the compatibility runtime"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn work_plan_preserves_legacy_devices_and_rejects_ambiguous_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let c = Catalog {
            root: dir.path().into(),
            registry: dir.path().join("reg"),
            alpine: dir.path().join("alpine"),
        };
        for os in ["ubuntu", "windows"] {
            let mut doc = c.draft(os, "example").unwrap();
            doc.data["state_dir"] = json!(dir.path().join("空 格,dir"));
            doc.data["qemu_runtime"] = json!("system");
            doc.data["qemu_args"] = json!([
                "-machine",
                "q35",
                "-accel",
                "tcg",
                "-device",
                "qemu-xhci",
                "-device",
                "usb-tablet"
            ]);
            let p = c.parse(&doc).unwrap();
            let plan = Plan::work(&p, &doc.data, &lease::token(), false).unwrap();
            assert!(
                plan.args
                    .iter()
                    .any(|a| a.contains("空 格,,dir")
                        && a.ends_with("disk.qcow2,format=qcow2,if=ide"))
            );
            assert!(plan.args.contains(&format!(
                "user,id=worknet,hostfwd=tcp:127.0.0.1:{}-:22",
                p.ssh.unwrap()
            )));
            assert!(plan.args.contains(&"-S".to_owned()));
            for args in [
                json!(["-m", "1024"]),
                json!(["-machine", "pc,accel=kvm", "-accel", "tcg"]),
                json!(["-drive", "file=another.img"]),
                json!(["-device", "usb-tablet", "-device", "usb-tablet"]),
                json!(["-readconfig", "untrusted"]),
                json!(["--qmp", "stdio"]),
                json!(["-daemonize"]),
            ] {
                doc.data["qemu_args"] = args;
                assert!(Plan::work(&p, &doc.data, &lease::token(), false).is_err());
            }
        }
    }
}
