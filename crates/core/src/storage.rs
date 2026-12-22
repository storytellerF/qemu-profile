//! Closed-disk operations. Never override QEMU's own image locks.
use crate::{
    command,
    lease::{self, exists},
    plan::image_tool,
    platform::{file_info, plain},
    profile::Profile,
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::Command,
};

pub const DISK: &str = "disk.qcow2";
pub const IDENTITY: &str = "disk-identity.json";
pub const LAYER: &str = "disk-layer.json";
pub const PENDING: &str = "disk-layer.pending.json";
pub const BOOTSTRAP: &str = "layer-after-install.json";

pub fn bytes(size: &str) -> Result<u64> {
    let unit = if size.ends_with('G') {
        1u64 << 30
    } else {
        1u64 << 20
    };
    size.strip_suffix(['G', 'M'])
        .context("Invalid disk size")?
        .parse::<u64>()?
        .checked_mul(unit)
        .filter(|n| *n > 0 && *n <= i64::MAX as u64)
        .context("Invalid disk capacity")
}

pub fn run(cmd: &mut Command, action: &str) -> Result<Vec<u8>> {
    let result = cmd.output().context("qemu-img unavailable")?;
    ensure!(
        result.status.success(),
        "qemu-img {action} failed ({}). Check the disk, format, free space and image locks",
        result.status
    );
    Ok(result.stdout)
}

// Verify the declared chain before asking qemu-img to follow any backing path.
// In particular, a lost receipt cannot turn an overlay into a standalone disk.
fn header(path: &Path, format: &str, base: Option<&Path>) -> Result<()> {
    plain(path)?;
    let mut file = File::open(path)?;
    let mut magic = [0; 4];
    file.read_exact(&mut magic)
        .context("Disk is empty or truncated")?;
    ensure!(
        (magic == *b"QFI\xfb") == (format == "qcow2"),
        "Disk format mismatch"
    );
    if format == "raw" {
        ensure!(base.is_none(), "RAW cannot have a backing file");
        return Ok(());
    }
    let mut v = [0; 4];
    file.read_exact(&mut v)?;
    let version = u32::from_be_bytes(v);
    ensure!([2, 3].contains(&version), "Unknown QCOW2 version");
    let mut offset = [0; 8];
    file.read_exact(&mut offset)?;
    let offset = u64::from_be_bytes(offset);
    file.read_exact(&mut v)?;
    let len = u32::from_be_bytes(v);
    if version == 3 {
        file.seek(SeekFrom::Start(72))?;
        let mut features = [0; 8];
        file.read_exact(&mut features)?;
        ensure!(
            u64::from_be_bytes(features) & 7 == 0,
            "Dirty, corrupt or external-data QCOW2 disk"
        );
    }
    if let Some(base) = base {
        ensure!(
            offset > 0 && (1..=1023).contains(&len),
            "Missing or invalid backing file"
        );
        file.seek(SeekFrom::Start(offset))?;
        let mut name = vec![0; len as usize];
        file.read_exact(&mut name)?;
        ensure!(
            Path::new(std::str::from_utf8(&name)?) == base,
            "Unexpected QCOW2 backing path"
        );
    } else {
        ensure!(offset == 0 && len == 0, "Unregistered QCOW2 backing file");
    }
    Ok(())
}

pub fn info(d: &Value, disk: &Path, format: &str, parent: Option<(&Path, &str)>) -> Result<u64> {
    header(disk, format, parent.map(|(p, _)| p))?;
    if let Some((base, fmt)) = parent {
        header(base, fmt, None)?;
    }
    let data = run(
        command(image_tool(d)?)
            .args(["info", "--output=json", "--backing-chain", "-f", format])
            .arg(disk),
        "info",
    )?;
    let chain: Vec<Value> = serde_json::from_slice(&data)?;
    ensure!(
        chain.len() == 1 + usize::from(parent.is_some()),
        "Unexpected backing chain depth"
    );
    let size = chain[0]["virtual-size"]
        .as_u64()
        .filter(|n| *n > 0)
        .context("Invalid disk capacity")?;
    for image in &chain {
        let details = &image["format-specific"]["data"];
        ensure!(
            image["dirty-flag"] != true
                && image["encrypted"] != true
                && image["snapshots"].as_array().is_none_or(Vec::is_empty)
                && details["corrupt"] != true
                && details["data-file"].is_null()
                && image["virtual-size"] == size,
            "Dirty, encrypted, mismatched or non-standalone image"
        );
    }
    ensure!(chain[0]["format"] == format, "Disk format mismatch");
    if let Some((base, fmt)) = parent {
        ensure!(
            chain[0]["backing-filename-format"] == fmt
                && chain[1]["format"] == fmt
                && dunce::canonicalize(
                    chain[1]["filename"]
                        .as_str()
                        .context("Missing base image")?
                )? == dunce::canonicalize(base)?,
            "Backing format or path changed"
        );
    }
    Ok(size)
}

pub fn overlay(d: &Value, base: &Path, format: &str, target: &Path) -> Result<()> {
    ensure!(!exists(target)?, "Overlay target exists");
    let size = info(d, base, format, None)?;
    let tool = image_tool(d)?;
    run(
        command(&tool)
            .args(["create", "-q", "-f", "qcow2", "-b"])
            .arg(base)
            .args(["-o", &format!("backing_fmt={format}")])
            .arg(target),
        "create",
    )?;
    ensure!(
        info(d, target, "qcow2", Some((base, format)))? == size,
        "Unexpected overlay size"
    );
    run(
        command(tool)
            .args(["compare", "-q", "-f", "qcow2", "-F", format])
            .arg(target)
            .arg(base),
        "compare",
    )?;
    Ok(())
}

pub fn generic(p: &Profile, d: &Value, create: bool) -> Result<u64> {
    let disk = p.home.join(DISK);
    let parent = d["disk_image"]
        .as_str()
        .map(|s| (Path::new(s), d["format"].as_str().unwrap_or("qcow2")));
    // Older generic profiles have no receipt. Adopt only after validating a
    // closed leaf and its declared chain. Never replace a previously seen disk.
    let receipt = p.home.join(IDENTITY);
    let prior: Option<Value> = exists(&receipt)?
        .then(|| lease::read(&receipt))
        .transpose()?;
    let backing = || -> Result<Option<Value>> {
        parent.map(|(path, format)| {
            Ok(serde_json::json!({"file":path,"format":format,"fingerprint":fingerprint(path)?}))
        }).transpose()
    };
    let before = backing()?;
    if !exists(&disk)? {
        ensure!(
            prior.is_none(),
            "Managed disk missing. Restore the original disk before starting"
        );
        ensure!(create, "No disk to clone");
        let stage = tempfile::Builder::new()
            .prefix(".disk-")
            .tempdir_in(&p.home)?;
        let tmp = stage.path().join(DISK);
        if let Some((base, fmt)) = parent {
            overlay(d, base, fmt, &tmp)?;
        } else {
            let size = p.disk_size.as_deref().context("Missing capacity")?;
            bytes(size)?;
            run(
                command("qemu-img")
                    .args(["create", "-q", "-f", "qcow2"])
                    .arg(&tmp)
                    .arg(size),
                "create",
            )?;
            ensure!(
                info(d, &tmp, "qcow2", None)? == bytes(size)?,
                "Wrong disk size"
            );
        }
        tempfile::TempPath::try_from_path(tmp)?.persist_noclobber(&disk)?;
    }
    let leaf = file_id(&disk)?;
    ensure!(file_info(&disk)?.links == 1, "Shared writable disk");
    if let Some(old) = &prior {
        ensure!(
            old["leaf"] == leaf && old["backing"] == serde_json::to_value(&before)?,
            "Managed disk or backing image changed"
        );
    }
    let size = info(d, &disk, "qcow2", parent)?;
    if parent.is_none() && d.get("disk_size").is_some() {
        ensure!(
            size == bytes(p.disk_size.as_deref().context("Missing capacity")?)?,
            "Disk capacity differs from the configured size"
        );
    }
    ensure!(
        leaf == file_id(&disk)? && before == backing()?,
        "Disk changed during verification"
    );
    let identity =
        serde_json::json!({"version":1, "leaf":leaf, "backing":before, "virtual_size":size});
    if let Some(old) = prior {
        ensure!(old == identity, "Changed disk identity or capacity");
    } else if create {
        lease::write(&receipt, &identity, false)?;
    }
    Ok(size)
}

pub fn fingerprint(path: &Path) -> Result<Value> {
    Ok(serde_json::to_value(file_info(path)?.fingerprint)?)
}
pub fn file_id(path: &Path) -> Result<Value> {
    Ok(serde_json::to_value(&file_info(path)?.fingerprint[..2])?)
}

pub fn base(record: &Value, template: bool) -> Result<PathBuf> {
    let path = PathBuf::from(record["base"].as_str().context("Missing base disk path")?);
    let sha = record["sha256"].as_str().context("Missing base checksum")?;
    let id = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|n| n.to_str())
        .context("Invalid base directory")?;
    ensure!(
        record["version"] == 1
            && if template {
                record["mode"] == "template"
            } else {
                matches!(record["mode"].as_str(), Some("private" | "clone"))
            },
        "Unknown disk layer"
    );
    ensure!(
        lease::valid_hex(id, 32)
            && path.ends_with("base.qcow2")
            && path == dunce::canonicalize(&path)?
            && lease::valid_hex(sha, 64)
            && file_info(&path)?.links == 1
            && plain(&path)?.permissions().readonly()
            && fingerprint(&path)? == record["fingerprint"],
        "Missing, writable or changed backing file"
    );
    if template {
        ensure!(crate::checksum(&path)? == sha, "Template checksum mismatch");
    }
    Ok(path)
}

pub fn binding(p: &Profile) -> Value {
    serde_json::json!({"name":p.name,"ssh_port":p.ssh,"qmp_port":p.qmp,"appium_port":p.service})
}

pub fn work(p: &Profile, d: &Value) -> Result<Option<Value>> {
    let h = &p.home;
    let disk = h.join(DISK);
    ensure!(
        !exists(&h.join(PENDING))? && !exists(&h.join(BOOTSTRAP))?,
        "Incomplete disk initialization"
    );
    ensure!(
        file_info(&disk)?.links == 1,
        "Work disk is missing or shared"
    );
    let path = h.join(LAYER);
    let (size, layer) = if exists(&path)? {
        let layer: Value = lease::read(&path)?;
        let parent = base(&layer, false)?;
        let size = info(d, &disk, "qcow2", Some((&parent, "qcow2")))?;
        ensure!(
            layer["guest"] == serde_json::to_value(h)?
                && layer["leaf"] == file_id(&disk)?
                && layer["virtual_size"] == size,
            "Work disk does not match the instance receipt"
        );
        if !exists(&h.join("installed.json"))? {
            ensure!(
                layer["mode"] == "clone"
                    && layer["binding"] == binding(p)
                    && layer["instance"]
                        .as_str()
                        .is_some_and(|s| lease::valid_hex(s, 32)),
                "Unconfirmed clone identity or ports"
            );
            if p.os == "ubuntu" {
                let seed = h.join("seed.iso");
                plain(&seed)?;
                ensure!(
                    d["acceptance"].as_array().is_none_or(Vec::is_empty)
                        && layer["seed_sha256"] == crate::checksum(&seed)?,
                    "Ubuntu clone seed or acceptance changed"
                );
            }
        }
        (size, Some(layer))
    } else {
        ensure!(
            exists(&h.join("installed.json"))?,
            "No completed installation. Use the explicit installation or resume command"
        );
        (info(d, &disk, "qcow2", None)?, None)
    };
    if let Some(expected) = d["disk_size"].as_str() {
        ensure!(
            size == bytes(expected)?,
            "Installed work disk capacity mismatch"
        );
    }
    Ok(layer)
}
