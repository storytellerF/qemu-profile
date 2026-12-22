//! Share the legacy writer mutex and keep clone names and ports exclusive.
use crate::{
    Catalog, lease, lock, private_dir,
    profile::{Profile, identifier},
    storage,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn path(c: &Catalog, p: &Profile) -> PathBuf {
    c.registry.join(format!("{}.json", p.id))
}

pub fn current(c: &Catalog, p: &Profile) -> Result<Option<Value>> {
    let file = path(c, p);
    if !lease::exists(&file)? {
        return Ok(None);
    }
    let item: Value = lease::read(&file)?;
    let home = Path::new(
        item["state_dir"]
            .as_str()
            .context("Missing registry directory")?,
    );
    ensure!(
        home.is_absolute()
            && identifier(&crate::profile::registry_home(home)?) == p.id
            && item["id"] == p.id
            && item["os"] == p.os
            && item["graphical"] == p.graphical
            && !ports(&item)?.is_empty(),
        "Registry identity mismatch"
    );
    Ok(Some(item))
}

pub fn ports(item: &Value) -> Result<Vec<u16>> {
    ["ssh_port", "qmp_port", "appium_port"]
        .iter()
        .filter(|k| **k == "ssh_port" || !item[**k].is_null())
        .map(|k| {
            item[*k]
                .as_u64()
                .and_then(|n| u16::try_from(n).ok())
                .filter(|n| *n > 0)
                .context("Invalid registry port")
        })
        .collect()
}

pub fn write(c: &Catalog, p: &Profile, clone: bool, stage: Option<&Path>) -> Result<()> {
    private_dir(&c.registry)?;
    // Unrelated guests can reach this short critical section together.
    // Only the registry writer waits. Per-VM guards still reject duplicate starts.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let _guard = loop {
        match lock(&c.registry.join("registry.guard")) {
            Err(e)
                if matches!(
                    e.downcast_ref::<std::fs::TryLockError>(),
                    Some(std::fs::TryLockError::WouldBlock)
                ) && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(std::time::Duration::from_millis(20))
            }
            result => break result?,
        }
    };
    let original = current(c, p)?;
    ensure!(
        stage.is_none() || original.is_none(),
        "Clone destination already registered"
    );
    ensure!(
        clone || !original.as_ref().is_some_and(|v| v["clone"] == true),
        "Restore missing clone layer"
    );
    for entry in fs::read_dir(&c.registry)? {
        let file = entry?.path();
        if file.extension().is_none_or(|s| s != "json") || file == path(c, p) {
            continue;
        }
        let item: Value = lease::read(&file).context("Cannot verify registry conflicts")?;
        if clone || item["clone"] == true {
            let name = item["name"].as_str().context("Invalid registered name")?;
            ensure!(
                !p.name.eq_ignore_ascii_case(name)
                    && ports(&item)?
                        .into_iter()
                        .all(|port| ![p.ssh, p.service, p.qmp].contains(&Some(port))),
                "Clone conflicts with a registered name or port"
            );
        }
    }
    let mut record = storage::binding(p);
    record["id"] = json!(p.id);
    record["state_dir"] = json!(p.home);
    record["os"] = json!(p.os);
    record["graphical"] = json!(p.graphical);
    record["cpus"] = json!(p.cpus);
    record["memory"] = json!(p.memory);
    record["qmp_capture"] = json!(true);
    if clone {
        record["clone"] = json!(true)
    }
    if let Some(stage) = stage {
        ensure!(
            clone && !lease::exists(&p.home)?,
            "Clone destination appeared"
        );
        crate::platform::move_new(stage, &p.home)?;
    }
    lease::write(&path(c, p), &record, original.is_some())
}
