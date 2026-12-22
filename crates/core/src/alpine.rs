//! Read-only subset of vm-state.py. Only accept a published native identity.
//! The compatibility launcher owns partial launches, networking and all writes.
use crate::{
    Live, Phase, Service,
    lease::{self, exists},
    platform::{self, Identity},
    profile::{Profile, identifier},
    read_text, services,
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::path::Path;

#[derive(Debug, Deserialize, PartialEq, Eq)]
struct Owned {
    shell_pid: u32,
    pid: u32,
    identity: Identity,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum Evidence {
    None,
    Unknown,
    NativeUnknown,
    Launched { shell_pid: u32 },
    NativeLaunched { pid: u32 },
    Owned { record: Owned },
}

#[derive(Deserialize)]
struct Snapshot {
    generation: String,
    phase: String,
    process: Evidence,
}

fn text(path: &Path) -> Result<Option<String>> {
    if !exists(path)? {
        return Ok(None);
    }
    platform::plain(path)?;
    Ok(Some(read_text(path)?.trim().to_owned()))
}

fn pointer(path: &Path, pending: bool) -> Result<Option<u32>> {
    let Some(value) = text(path)? else {
        return Ok(None);
    };
    if pending && value.starts_with('{') {
        let data: serde_json::Value = serde_json::from_str(&value)?;
        ensure!(data["kind"] == "native", "Invalid launch evidence");
        return Ok(Some(serde_json::from_value(data["pid"].clone())?));
    }
    Ok(Some(value.parse().context("Invalid QEMU PID pointer")?))
}

fn evidence(h: &Path, name: &str) -> Result<(Option<Owned>, bool, bool)> {
    let vms = h.parent().context("Missing Alpine VM directory")?;
    let run = vms.parent().context("Missing Alpine root")?.join("run");
    let active = run.join("active-vm.lock");
    let busy = exists(&run.join("vm-operation.lock"))?;
    let selected = text(&active.join("vm-name"))?;
    ensure!(
        !exists(&active)? || selected.as_ref().is_some_and(|v| !v.is_empty()),
        "Alpine reservation not fully published"
    );
    let current = selected.as_deref() == Some(name);
    let mut pointers = vec![pointer(&vms.join(format!("{name}.pid")), false)?];
    let file = vms.join(format!("{name}.qemu.json"));
    let mut owner = exists(&file)?
        .then(|| lease::read::<Owned>(&file))
        .transpose()?;
    if current {
        let launch = pointer(&active.join("launch.pid"), true)?;
        ensure!(
            launch.is_some() || !exists(&active.join("launch-pending"))?,
            "Incomplete Alpine PID publication"
        );
        pointers.extend([launch, pointer(&active.join("qemu.pid"), false)?]);
        let snapshot = active.join("lifecycle.json");
        if exists(&snapshot)? {
            let snap: Snapshot = lease::read(&snapshot)?;
            ensure!(!snap.generation.is_empty(), "Missing Alpine generation");
            let valid = match &snap.process {
                Evidence::None => matches!(
                    snap.phase.as_str(),
                    "reserved" | "network-starting" | "network-ready"
                ),
                Evidence::Unknown | Evidence::NativeUnknown => snap.phase == "spawning",
                Evidence::Launched { .. } | Evidence::NativeLaunched { .. } => {
                    snap.phase == "launched"
                }
                Evidence::Owned { .. } => matches!(snap.phase.as_str(), "registered" | "ready"),
            };
            ensure!(
                valid || matches!(snap.phase.as_str(), "stopping" | "recovery-required"),
                "Inconsistent Alpine lifecycle snapshot"
            );
            match snap.process {
                Evidence::Owned { record } => {
                    ensure!(
                        owner.as_ref().is_none_or(|v| v == &record),
                        "Conflicting Alpine process identities"
                    );
                    owner = Some(record);
                }
                Evidence::None => (),
                Evidence::Launched { shell_pid } => pointers.push(Some(shell_pid)),
                Evidence::NativeLaunched { pid } => pointers.push(Some(pid)),
                Evidence::Unknown | Evidence::NativeUnknown => {
                    ensure!(owner.is_some(), "Unconfirmed Alpine launch")
                }
            }
        }
    }
    for pid in pointers.into_iter().flatten() {
        ensure!(
            pid > 0 && owner.as_ref().is_some_and(|record| record.shell_pid == pid),
            "Incomplete or conflicting Alpine PID evidence. Inspect the compatibility launcher"
        );
    }
    Ok((owner, current, busy))
}

pub fn status(p: &Profile) -> Result<Live> {
    ensure!(identifier(&p.home) == p.id, "Alpine instance path changed");
    let sample = evidence(&p.home, &p.name)?;
    let mut live = Live::new(if sample.1 {
        Phase::RecoveryRequired
    } else {
        Phase::Stopped
    });
    live.busy = sample.2;
    live.dedicated = exists(&p.home.join("dedicated.json"))?;
    if let Some(owner) = &sample.0 {
        ensure!(owner.shell_pid > 0, "Invalid shell PID");
        if !owner.identity.retired(owner.pid)? {
            owner.identity.verify(owner.pid)?;
            live.pid = Some(owner.pid);
            live.state = Phase::Running;
            if let Some(port) = p.ssh {
                let ssh = services::banner(port);
                live.ssh_status = Some(ssh);
                live.ssh_ready = Some(ssh == Service::Protocol);
            }
            if let Some(port) = p.service {
                let docker = services::endpoint(port, true);
                live.service_status = Some(docker);
                live.service_ready = Some(docker == Service::Ready);
            }
            owner.identity.verify(owner.pid)?;
        }
    }
    ensure!(
        sample == evidence(&p.home, &p.name)?,
        "Alpine operation changed. Refresh status"
    );
    Ok(live)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    #[test]
    fn partial_state_does_not_authorize_a_stopped_or_running_observation() {
        let temp = tempfile::tempdir().unwrap();
        let vms = temp.path().join("vms");
        let home = vms.join("test");
        let active = temp.path().join("run/active-vm.lock");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&active).unwrap();
        fs::write(active.join("vm-name"), "test").unwrap();
        fs::write(active.join("launch-pending"), "").unwrap();
        assert!(evidence(&home, "test").is_err());
        fs::write(active.join("launch.pid"), r#"{"kind":"native","pid":1}"#).unwrap();
        assert!(evidence(&home, "test").is_err());
        let owner = json!({"pid":std::process::id(),"shell_pid":1,"identity":platform::identity(std::process::id()).unwrap()});
        lease::write(
            &active.join("lifecycle.json"),
            &json!({"generation":"abc","phase":"ready","process":{"kind":"owned","record":owner}}),
            false,
        )
        .unwrap();
        assert!(evidence(&home, "test").unwrap().0.is_some());
        fs::write(vms.join("test.pid"), "2").unwrap();
        assert!(evidence(&home, "test").is_err());
    }
}
