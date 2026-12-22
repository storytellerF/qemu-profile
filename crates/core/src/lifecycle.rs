use crate::{
    Catalog, Document, Engine, bash,
    catalog::{Live, Phase},
    command, compat, native,
    profile::Profile,
    runtime_dir,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
    process::Stdio,
};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Install,
    Start,
    Stop,
    Restart,
    Quit,
    Recover,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub action: Action,
    pub launch: Option<String>,
    pub revision: Option<String>,
    pub requirements: Option<PathBuf>,
    #[serde(default)]
    pub wait: bool,
}

impl Catalog {
    pub fn screenshot(&self, key: &str, expected: Option<&str>) -> Result<Vec<u8>> {
        let entry = self.find(key)?;
        let p = &entry.profile;
        ensure!(entry.capture && p.graphical, "No graphical surface");
        let bytes = if p.engine == Engine::Disk {
            native::screenshot(p, expected)?
        } else {
            let r = crate::machine::Record::read(&p.home)?.context("No active launch")?;
            ensure!(
                expected.is_none_or(|id| id == r.launch),
                crate::Failure::LaunchChanged
            );
            ensure!(
                matches!(r.phase, Phase::Booting | Phase::Ready),
                "Guest is not available for capture"
            );
            let mut q = r.monitor(&p.home)?;
            let png = native::capture(&mut q, p, r.pid, r.identity.validate()?)?;
            r.require(&p.home)?;
            png
        };
        ensure!(
            bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.len() <= 8 * 1024 * 1024,
            "Invalid PNG frame"
        );
        Ok(bytes)
    }

    pub fn execute(&self, key: &str, request: &Request) -> Result<()> {
        self.execute_with_launch(key, request).map(|_| ())
    }

    /// Return the launch ID created by this call, never one sampled later.
    pub fn execute_with_launch(&self, key: &str, request: &Request) -> Result<Option<String>> {
        let id = self.find(key)?.profile.id;
        let _guard = self.operation_lock(&id)?;
        let entry = self.find(&id)?;
        let doc = entry
            .document
            .context("Import the matching configuration before managing this VM")?;
        ensure!(
            request
                .revision
                .as_ref()
                .is_none_or(|v| Some(v) == doc.revision.as_ref()),
            crate::Failure::RevisionChanged
        );
        let p = &entry.profile;
        if p.engine == Engine::Work
            && p.kind(&doc.data).native()
            && request.action != Action::Install
        {
            return crate::work::execute(self, p, &doc.data, request);
        }
        let _disk_guards = if p.engine == Engine::Disk {
            if request.action == Action::Start {
                crate::private_dir(&p.home)?;
            }
            ensure!(p.home.is_dir(), "No disk instance");
            Some(native::guard(p)?)
        } else {
            None
        };
        if request.action == Action::Recover {
            ensure!(
                p.engine == Engine::Disk,
                "Use the compatibility recovery tool for this runtime"
            );
            return native::recover(p, &doc.data, request.launch.as_deref()).map(|_| None);
        }
        let live = self.live(p)?;
        ensure!(!live.busy, crate::Failure::LeaseRetained);
        let action = request.action;
        ensure!(
            request.requirements.is_none()
                || (matches!(action, Action::Install | Action::Start) && p.engine == Engine::Work),
            "Requirements apply to work guest installation or startup only"
        );
        if matches!(action, Action::Stop | Action::Quit | Action::Restart) {
            ensure!(
                matches!(
                    live.state,
                    Phase::Running | Phase::Ready | Phase::Paused | Phase::Stopping
                ) || (action == Action::Quit
                    && p.engine == Engine::Disk
                    && live.pid.is_some()
                    && live.qmp_ready == Some(false)),
                "VM has no verified active launch"
            );
            ensure!(
                request
                    .launch
                    .as_ref()
                    .is_none_or(|v| live.launch.as_ref() == Some(v)),
                crate::Failure::LaunchChanged
            );
            ensure!(
                action != Action::Quit || p.engine == Engine::Disk,
                "Use the recovery tool for legacy guests"
            );
            let wait = request.wait || action == Action::Restart;
            if p.engine == Engine::Disk {
                if action == Action::Restart {
                    self.plan(&id)?.preflight()?;
                    if let Some(iso) = doc.data["installer_iso"].as_str() {
                        crate::platform::plain(std::path::Path::new(iso))
                            .context("Boot ISO unavailable")?;
                    }
                    crate::storage::run(crate::command("qemu-img").arg("--version"), "probe")?;
                }
                native::stop(
                    p,
                    live.launch.as_deref().context("No verified launch")?,
                    action == Action::Quit,
                    wait,
                )?;
            } else {
                self.legacy(p, &doc, &live, Action::Stop, wait, None)?;
            }
            if action != Action::Restart {
                return Ok(None);
            }
        } else {
            ensure!(
                live.state == Phase::Stopped,
                "VM is running or needs recovery"
            );
        }
        if action == Action::Install {
            ensure!(p.engine != Engine::Disk, "Start disk profiles directly");
            if p.engine == Engine::Work {
                let d = &doc.data;
                let file = d["base_image"]
                    .as_str()
                    .or_else(|| d["installer_iso"].as_str())
                    .context("需要安装介质")?;
                ensure!(
                    std::path::Path::new(file).is_file(),
                    "请先在配置中选择安装介质。"
                );
                let key = d["access_key"].as_str().context("Missing access_key")?;
                ensure!(
                    std::path::Path::new(key).is_file()
                        && std::path::Path::new(&format!("{key}.pub")).is_file(),
                    "请先配置可用的 SSH 密钥对。"
                );
                ensure!(
                    d["media_sha256"]
                        .as_str()
                        .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())),
                    "安装前需要核实介质 SHA-256。"
                );
                ensure!(
                    d["qemu_runtime"] != "virgl-whpx" || request.requirements.is_some(),
                    "VirGL 安装需要指定运行要求文件。"
                );
            }
            ensure!(
                !p.home.join("disk.qcow2").try_exists()?,
                "Installation would overlap an existing disk"
            );
        }
        if p.engine == Engine::Disk {
            return native::start(p, &doc.data).map(Some);
        }
        let next = if action == Action::Install {
            Action::Install
        } else {
            Action::Start
        };
        self.legacy(p, &doc, &live, next, false, request.requirements.as_ref())
            .map(|_| None)
    }

    fn legacy(
        &self,
        p: &Profile,
        doc: &Document,
        live: &Live,
        action: Action,
        wait: bool,
        requirements: Option<&PathBuf>,
    ) -> Result<()> {
        // Run the exact reviewed bytes, independent of edits to the source file.
        let path = self.path(p);
        ensure!(
            Document::load(&path)?.text()? == doc.text()?,
            "Configuration changed"
        );
        let mut cmd = if p.engine == Engine::Work {
            let mut cmd = compat::script(self, "guest-vm.py")?;
            cmd.arg(match action {
                Action::Stop => "stop",
                Action::Install => "install",
                _ => "run",
            })
            .arg(&path);
            if action == Action::Stop {
                cmd.arg("--if-launch").arg(
                    live.launch
                        .as_ref()
                        .context("Use the original supervisor for pre-v2 guests")?,
                );
                if wait {
                    cmd.arg("--wait");
                }
            }
            if let Some(file) = requirements {
                cmd.arg("--requirements").arg(file);
            }
            cmd
        } else if action == Action::Install {
            let mut cmd = command(bash());
            compat::configure(self, &mut cmd);
            cmd.arg(runtime_dir()?.join("scripts/create-vm.sh"))
                .arg(path);
            cmd
        } else {
            let mut cmd = compat::script(
                self,
                if action == Action::Stop {
                    "stop-vm.py"
                } else {
                    "start-vm.py"
                },
            )?;
            cmd.arg(path);
            cmd
        };
        let mut log = tempfile::tempfile()?;
        let status = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log.try_clone()?)
            .status()
            .context("Failed to start the compatibility runtime")?;
        if !status.success() {
            let len = log.metadata()?.len();
            log.seek(SeekFrom::Start(len.saturating_sub(4096)))?;
            let mut text = String::new();
            let _ = log.read_to_string(&mut text);
            let reason = text
                .lines()
                .rev()
                .find(|line| {
                    line.starts_with("Guest operation failed:") && !line.contains("Command ")
                })
                .filter(|line| line.len() < 280 && !line.contains("osk="))
                .unwrap_or("Check runtime prerequisites and the private VM log");
            anyhow::bail!("Runtime exited with {status} · {reason}");
        }
        Ok(())
    }

    pub fn log_tail(&self, key: &str) -> Result<String> {
        let entry = self.find(key)?;
        let path = entry.profile.home.join("qemu.log");
        ensure!(path.symlink_metadata()?.is_file(), "No QEMU log file");
        let mut file = File::open(path)?;
        let start = file.metadata()?.len().saturating_sub(16384);
        file.seek(SeekFrom::Start(start))?;
        let mut text = vec![];
        file.take(16384).read_to_end(&mut text)?;
        Ok(String::from_utf8_lossy(&text)
            .lines()
            .filter(|l| !l.contains("osk="))
            .collect::<Vec<_>>()
            .join("\n"))
    }
}
