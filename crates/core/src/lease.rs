//! The .guard files provide short-lived kernel exclusion. The .lock directories
//! are durable evidence, never a timeout-based permission to steal a reservation.
use crate::{
    FileLock, lock,
    platform::{self, Identity},
    profile::digest,
    publish, read_text,
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{fs, path::Path};
use uuid::Uuid;

pub const SESSION: &str = "session.lock";
pub const TEST: &str = "test-environment.lock";

pub fn exists(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

pub fn read<T: DeserializeOwned>(path: &Path) -> Result<T> {
    platform::plain(path).with_context(|| {
        format!(
            "Invalid or missing {}",
            path.file_name().unwrap_or_default().to_string_lossy()
        )
    })?;
    Ok(serde_json::from_str(&read_text(path)?)?)
}

/// Older Python clients use the system code page to read some records.
pub fn write(path: &Path, record: &impl Serialize, replace: bool) -> Result<()> {
    use std::fmt::Write;
    let text = serde_json::to_string(record)?;
    let mut ascii = String::with_capacity(text.len());
    for c in text.encode_utf16() {
        if c < 128 {
            ascii.push(c as u8 as char)
        } else {
            write!(ascii, "\\u{c:04x}")?
        }
    }
    publish(path, ascii.as_bytes(), replace)
}

pub fn valid_hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub fn token() -> String {
    Uuid::new_v4().simple().to_string()
}

pub fn location(path: &Path) -> Result<String> {
    let host = hostname::get()?;
    #[cfg(unix)]
    let namespace = fs::read_link("/proc/self/ns/pid")?;
    #[cfg(windows)]
    let namespace = std::path::PathBuf::new();
    let path = if exists(path)? {
        dunce::canonicalize(path)?
    } else {
        dunce::canonicalize(path.parent().context("Missing parent")?)?
            .join(path.file_name().context("Missing lease name")?)
    };
    let name = path.to_str().context("Non Unicode instance directory")?;
    #[cfg(windows)]
    let name = name.to_lowercase();
    Ok(digest(format!(
        "{}\0{}\0{name}",
        host.to_str().context("Invalid host name")?,
        namespace.display()
    )))
}

pub fn scope(home: &Path) -> Result<bool> {
    let path = home.join("dedicated.json");
    if !exists(&path)? {
        return Ok(false);
    }
    let marker: Value = read(&path)?;
    let scope = marker["scope"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .context("Invalid dedicated guest marker")?;
    ensure!(
        marker == json!({"scope":scope}),
        "Invalid dedicated guest marker"
    );
    ensure!(
        std::env::var("QEMU_GUEST_SCOPE").as_deref() == Ok(scope),
        crate::Failure::ScopeDenied
    );
    Ok(true)
}

pub fn pending_stop(home: &Path) -> Result<bool> {
    if !exists(home)? {
        return Ok(false);
    }
    if exists(&home.join("stop.lock"))? {
        return Ok(true);
    }
    for entry in fs::read_dir(home)? {
        if entry?.file_name().to_string_lossy().starts_with("stop-") {
            return Ok(true);
        }
    }
    Ok(false)
}

pub struct Guards {
    _session: FileLock,
    _test: FileLock,
    _stop: FileLock,
}

impl Guards {
    pub fn acquire(home: &Path) -> Result<Self> {
        scope(home)?;
        let guards = Self {
            _session: lock(&home.join("session.guard"))?,
            _test: lock(&home.join("test-environment.guard"))?,
            _stop: lock(&home.join("stop.guard"))?,
        };
        scope(home)?;
        ensure!(
            !pending_stop(home)?,
            "Retained stop request. Inspect the original supervisor"
        );
        Ok(guards)
    }
    pub fn idle(&self, home: &Path) -> Result<()> {
        scope(home)?;
        ensure!(
            !pending_stop(home)? && !exists(&home.join(TEST))? && !exists(&home.join(SESSION))?,
            crate::Failure::LeaseRetained
        );
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum OwnerState {
    Absent,
    Active,
    OwnerExited,
    CleanupUncertain,
    Unknown,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
enum Phase {
    Preparing,
    Active,
    CleanupUncertain,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Owner {
    version: u8,
    location: String,
    pid: u32,
    identity: Identity,
    pub token: String,
    phase: Phase,
    work: Value,
}

impl Owner {
    pub fn load(path: &Path) -> Result<Option<Self>> {
        if !exists(path)? {
            return Ok(None);
        }
        let meta = path.symlink_metadata()?;
        ensure!(
            meta.is_dir() && !platform::redirected(&meta),
            "Invalid lease directory"
        );
        for entry in fs::read_dir(path)? {
            ensure!(
                entry?.file_name() == "owner.json",
                "Unexpected lease files. Inspect before recovery"
            );
        }
        let owner: Self = read(&path.join("owner.json"))?;
        ensure!(
            owner.version == 1
                && owner.pid != 0
                && valid_hex(&owner.token, 32)
                && owner.location == location(path)?
                && owner.work["kind"].is_string()
                && (owner.phase != Phase::Preparing || owner.work == json!({"kind":"idle"})),
            "Invalid lease or different host/directory"
        );
        owner.identity.validate()?;
        Ok(Some(owner))
    }
    pub fn state(&self) -> Result<OwnerState> {
        if self.phase == Phase::CleanupUncertain {
            return Ok(OwnerState::CleanupUncertain);
        }
        if self.identity.retired(self.pid)? {
            return Ok(OwnerState::OwnerExited);
        }
        self.identity.verify(self.pid)?;
        Ok(OwnerState::Active)
    }
    pub fn status(path: &Path) -> OwnerState {
        Self::load(path)
            .and_then(|o| o.map_or(Ok(OwnerState::Absent), |v| v.state()))
            .unwrap_or(OwnerState::Unknown)
    }
    pub fn launcher(home: &Path, launch: &str) -> Result<Self> {
        let path = home.join(SESSION);
        let pid = std::process::id();
        let token = token();
        let owner = Self {
            version: 1,
            location: location(&path)?,
            pid,
            identity: platform::identity(pid)?,
            token,
            phase: Phase::Active,
            work: json!({"kind":"qemu","launch":launch}),
        };
        let stage = tempfile::Builder::new()
            .prefix(".session-")
            .tempdir_in(home)?;
        let dir = stage.path().join("session");
        platform::private_new(&dir)?;
        write(&dir.join("owner.json"), &owner, false)?;
        platform::move_new(&dir, &path).context("Cannot publish exclusive launch lease")?;
        Ok(owner)
    }
    pub fn matches(&self, session: &str, launch: &str) -> bool {
        self.phase == Phase::Active
            && self.token == session
            && self.work == json!({"kind":"qemu","launch":launch})
    }
    pub fn abandoned_work(&self) -> Result<Value> {
        ensure!(
            self.state()? == OwnerState::OwnerExited,
            "Active, retained or unverified lease"
        );
        let mut work = self.work.clone();
        if let Some(child) = work.as_object_mut().and_then(|o| o.remove("child")) {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Child {
                pid: u32,
                identity: Identity,
            }
            let child: Child =
                serde_json::from_value(child).context("Unconfirmed transport handoff")?;
            ensure!(
                child.identity.retired(child.pid)?,
                "Transport child may still be running"
            );
        }
        Ok(work)
    }

    pub fn recoverable(&self) -> Result<()> {
        if self.abandoned_work()? != json!({"kind":"idle"}) {
            bail!("Unresolved guest work. Use explicit guest recover for remote operations")
        }
        Ok(())
    }
    pub fn retire(&self, path: &Path) -> Result<()> {
        ensure!(
            Self::load(path)?.as_ref() == Some(self),
            "Lease changed before release"
        );
        let retired = path.with_file_name(format!(".released-{}", self.token));
        ensure!(!exists(&retired)?, "Unexpected retired lease");
        platform::move_new(path, &retired)?;
        // The rename commits release. A failed cleanup must not affect a later owner.
        let _ = fs::remove_file(retired.join("owner.json")).and_then(|()| fs::remove_dir(retired));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guards_exclude_writers_and_release_on_drop() {
        let d = tempfile::tempdir().unwrap();
        let guards = Guards::acquire(d.path()).unwrap();
        assert!(Guards::acquire(d.path()).is_err());
        drop(guards);
        Guards::acquire(d.path()).unwrap();
    }
    #[test]
    fn owner_cannot_move_or_be_replaced_before_release() {
        let d = tempfile::tempdir().unwrap();
        let h = d.path();
        let path = h.join(SESSION);
        let owner = Owner::launcher(h, &token()).unwrap();
        assert_eq!(Owner::status(&path), OwnerState::Active);
        assert!(owner.recoverable().is_err());
        let mut changed = owner.clone();
        changed.token = token();
        write(&path.join("owner.json"), &changed, true).unwrap();
        assert!(owner.retire(&path).is_err());
        fs::rename(path, h.join(TEST)).unwrap();
        assert_eq!(Owner::status(&h.join(TEST)), OwnerState::Unknown);
    }
}
