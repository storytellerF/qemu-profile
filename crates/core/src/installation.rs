//! Validate recorded installation inputs independently of the old installer.
use crate::{
    lease::{self, exists},
    profile::{Profile, digest},
    storage,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::path::Path;

fn normalized(mut v: Value) -> Value {
    for key in ["appium_sha256", "media_sha256"] {
        if let Some(s) = v[key]
            .as_str()
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            v[key] = json!(s.to_ascii_lowercase());
        }
    }
    v
}

// Match json.dumps(sort_keys=True, separators=(',', ':'), ensure_ascii=True).
fn initialization_hash(v: &Value) -> Result<String> {
    use std::fmt::Write;
    let mut sorted = v.clone();
    sorted.sort_all_objects();
    let mut text = String::new();
    for c in serde_json::to_string(&sorted)?.encode_utf16() {
        if c >= 127 {
            write!(text, "\\u{c:04x}")?
        } else {
            text.push(c as u8 as char)
        }
    }
    Ok(digest(text))
}

pub fn user(d: &Value) -> Result<&str> {
    let name = match d.get("ssh_user") {
        None => "developer",
        Some(s) => s.as_str().context("Invalid SSH user")?,
    };
    ensure!(
        name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-'),
        "Invalid SSH account"
    );
    Ok(name)
}

pub fn valid_package(name: &str) -> bool {
    let edge = |b: &u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    name.len() >= 2
        && name.as_bytes().first().is_some_and(edge)
        && name.as_bytes().last().is_some_and(edge)
        && name.bytes().all(|b| edge(&b) || b"+.-".contains(&b))
}

fn initialization(p: &Profile, record: &Value) -> Result<()> {
    let object = record.as_object().context("Invalid desktop receipt")?;
    let desktop = &record["desktop"];
    let runtime = &record["runtime"];
    let hooks = record["hooks"]
        .as_object()
        .context("Missing hooks receipt")?;
    ensure!(
        p.graphical
            && object.keys().all(|k| matches!(
                k.as_str(),
                "desktop" | "runtime" | "hooks" | "sha256" | "guest_scripts_v2"
            ))
            && record["sha256"]
                .as_str()
                .is_some_and(|s| lease::valid_hex(s, 64))
            && runtime.is_object()
            && desktop.as_object().is_some_and(|o| o
                .keys()
                .all(|k| matches!(k.as_str(), "width" | "height" | "packages"))),
        "Invalid desktop receipt"
    );
    for (key, min, max) in [("width", 800, 4096), ("height", 600, 4096)] {
        ensure!(
            desktop
                .get(key)
                .is_none_or(|v| v.as_u64().is_some_and(|n| (min..=max).contains(&n))),
            "Invalid desktop dimensions"
        );
    }
    let empty = json!([]);
    let packages = desktop.get("packages").unwrap_or(&empty);
    ensure!(
        packages == runtime.get("packages").unwrap_or(&empty)
            && packages.as_array().is_some_and(|items| items.is_empty()
                || (p.os == "ubuntu"
                    && items.iter().all(|v| v.as_str().is_some_and(valid_package)))),
        "Conflicting package receipt"
    );
    let declarations = &runtime["hooks"];
    ensure!(
        runtime
            .get("hooks")
            .is_none_or(|v| v.as_object().is_some_and(|o| o
                .keys()
                .all(|k| matches!(k.as_str(), "host_prepare" | "guest_setup"))))
            && hooks.len() == 2
            && hooks.contains_key("host_prepare")
            && hooks
                .get("guest_setup")
                .and_then(Value::as_array)
                .is_some_and(|h| declarations
                    .get("guest_setup")
                    .unwrap_or(&empty)
                    .as_array()
                    .is_some_and(|v| h.len() == v.len())),
        "Inconsistent setup hooks"
    );
    if p.service.is_none() {
        ensure!(
            runtime.get("appium").is_none()
                && (p.os == "ubuntu" || runtime.get("java").is_none())
                && [
                    &runtime["classpath"],
                    &runtime["environment"],
                    &record["hooks"]["host_prepare"],
                    &record["hooks"]["guest_setup"]
                ]
                .iter()
                .all(|v| v.is_null()
                    || v.as_array().is_some_and(Vec::is_empty)
                    || v.as_object().is_some_and(serde_json::Map::is_empty)),
            "Runtime requires an Appium profile"
        );
    }
    Ok(())
}

pub fn receipt(p: &Profile, d: &Value, requirements: Option<&Value>) -> Result<Value> {
    let sha = d["media_sha256"]
        .as_str()
        .context("Missing media checksum")?;
    let mut result = json!({"os":p.os,"arch":"x86_64","graphical":p.graphical,"ssh_user":user(d)?,"media_sha256":sha,"appium_sha256":d["appium"]["sha256"]});
    if let Some(req) = requirements {
        initialization(p, req)?;
        if p.service.is_none() {
            result["desktop_sha256"] = json!(initialization_hash(req)?);
        }
    }
    if let Some(helper) = d.get("desktop_helper") {
        let id = helper["sha256"]
            .as_str()
            .context("Missing desktop helper digest")?
            .to_ascii_lowercase();
        ensure!(
            p.os == "windows" && lease::valid_hex(&id, 64),
            "Invalid desktop helper"
        );
        result["desktop_helper_sha256"] = json!(id);
    }
    Ok(normalized(result))
}

pub fn check(p: &Profile, d: &Value) -> Result<bool> {
    let h = &p.home;
    let actual = normalized(
        lease::read(&h.join("installation.json"))
            .context("Missing installation receipt. Inspect installation before starting")?,
    );
    let path = h.join("runtime-requirements.json");
    let req = exists(&path)?.then(|| lease::read(&path)).transpose()?;
    let mut expected = receipt(p, d, req.as_ref())?;
    let obj = expected
        .as_object_mut()
        .context("Invalid installation record")?;
    if actual.get("ssh_user").is_none() {
        obj.remove("ssh_user");
    }
    if actual.get("arch").is_none() && p.service.is_some() {
        for k in ["arch", "graphical", "appium_sha256"] {
            obj.remove(k);
        }
    }
    ensure!(
        expected == actual,
        "Incompatible installation. Restore the original OS, media, account and desktop requirements"
    );
    let installed = h.join("installed.json");
    if !exists(&installed)? {
        ensure!(
            exists(&h.join(storage::LAYER))?,
            "Installation incomplete. Resume explicitly with guest run"
        );
        return Ok(false);
    }
    ensure!(
        lease::read::<Value>(&installed)? == json!({"os":p.os}),
        "Invalid installation acceptance receipt"
    );
    Ok(true)
}

/// Complete a first cold boot as a journalled hard-link and atomic replacement.
/// Called with all three guards, after verifying the installation and registry.
pub fn seal(p: &Profile, d: &Value) -> Result<()> {
    use crate::platform::{file_info, plain};
    use crate::storage::{BOOTSTRAP, DISK, LAYER, PENDING, file_id, fingerprint, info};
    use std::fs;
    let h = &p.home;
    let marker = h.join(BOOTSTRAP);
    if !exists(&marker)? {
        return Ok(());
    }
    let original: Value = lease::read(&marker)?;
    let journal = h.join(PENDING);
    let receipt = h.join(LAYER);
    let disk = h.join(DISK);
    let pending = exists(&journal)?;
    let previous: Option<Value> = exists(&receipt)?
        .then(|| lease::read(&receipt))
        .transpose()?;
    if !pending && let Some(layer) = previous.as_ref() {
        let base = storage::base(layer, false)?;
        ensure!(
            layer["mode"] == "private"
                && original == json!({"disk":file_id(&base)?})
                && layer["guest"] == json!(h)
                && layer["leaf"] == file_id(&disk)?
                && layer["virtual_size"] == info(d, &disk, "qcow2", Some((&base, "qcow2")))?,
            "Mismatched installation receipt"
        );
        return Ok(fs::remove_file(marker)?);
    }
    let old: Option<Value> = pending.then(|| lease::read(&journal)).transpose()?;
    let base = if let Some(old) = &old {
        Path::new(old["base"].as_str().context("Missing base in journal")?).to_owned()
    } else {
        h.join("bases").join(lease::token()).join("base.qcow2")
    };
    let dir = base.parent().context("Missing base directory")?;
    ensure!(
        dir.parent() == Some(h.join("bases").as_path())
            && dir
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|s| lease::valid_hex(s, 32))
            && base.ends_with("base.qcow2"),
        "Invalid private base directory"
    );
    if !pending {
        crate::private_dir(&h.join("bases"))?;
        crate::platform::private_new(dir)?;
    }
    ensure!(
        dunce::canonicalize(dir)? == dir,
        "Redirected base directory"
    );
    let source = if pending && exists(&base)? {
        &base
    } else {
        &disk
    };
    let before = fingerprint(source)?;
    ensure!(
        original == json!({"disk":file_id(source)?})
            && (source != &disk || file_info(source)?.links == 1),
        "Installed disk changed"
    );
    let size = info(d, source, "qcow2", None)?;
    storage::run(
        crate::command(crate::plan::image_tool(d)?)
            .args(["check", "-q", "-f", "qcow2"])
            .arg(source),
        "check",
    )?;
    let mut record = json!({"version":1,"mode":"private","guest":h,"base":base,"virtual_size":size,"fingerprint":before,"sha256":crate::checksum(source)?});
    ensure!(fingerprint(source)? == before, "Disk changed while hashing");
    if let Some(old) = old {
        if let Some(id) = old.get("leaf") {
            record["leaf"] = id.clone();
        }
        ensure!(
            old == record && previous.as_ref().is_none_or(|v| v == &record),
            "Inconsistent overlay journal"
        );
    } else {
        lease::write(&journal, &record, false)?;
    }
    lease::scope(h)?;
    if !exists(&base)? {
        fs::hard_link(&disk, &base)?;
    }
    ensure!(fingerprint(&base)? == before, "Base changed during handoff");
    if file_id(&disk)? == file_id(&base)? {
        ensure!(
            file_info(&base)?.links == 2,
            "Unexpected alias to the original disk"
        );
        let stage = tempfile::Builder::new().prefix(".layer-").tempdir_in(h)?;
        let leaf = stage.path().join(DISK);
        storage::overlay(d, &base, "qcow2", &leaf)?;
        record["leaf"] = file_id(&leaf)?;
        lease::write(&journal, &record, true)?;
        lease::scope(h)?;
        ensure!(
            fingerprint(&disk)? == before
                && fingerprint(&base)? == before
                && file_info(&leaf)?.links == 1
                && file_id(&leaf)? == record["leaf"],
            "Disk changed before overlay commit"
        );
        fs::rename(leaf, &disk)?;
    }
    ensure!(
        file_info(&base)?.links == 1
            && file_info(&disk)?.links == 1
            && file_id(&disk)? == record["leaf"]
            && info(d, &disk, "qcow2", Some((&base, "qcow2")))? == size,
        "Unverified overlay handoff"
    );
    let mut permissions = plain(&base)?.permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&base, permissions)?;
    storage::base(&record, false)?;
    lease::scope(h)?;
    lease::write(&receipt, &record, previous.is_some())?;
    fs::remove_file(journal)?;
    Ok(fs::remove_file(marker)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn initialization_matches_python_ascii_serialization() {
        assert_eq!(
            initialization_hash(&json!({"z":"中","a":[42]})).unwrap(),
            digest(r#"{"a":[42],"z":"\u4e2d"}"#)
        );
    }
}
