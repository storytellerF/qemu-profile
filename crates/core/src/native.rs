//! Generic x86_64 guests use a private overlay and a per-launch monitor.
//! A launch is published while the CPU is paused, before the first instruction.
use crate::{
    catalog::{Live, Phase},
    command, endpoint,
    lease::{self, Guards},
    platform::{self, birth},
    profile::Profile,
    publish,
    qmp::Qmp,
    read_text,
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    process::Stdio,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Launch {
    id: String,
    pid: u32,
    created: u64,
    shutting_down: bool,
    // v0.1 records use a shared socket directory and lack this location.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    location: Option<String>,
}

fn record(p: &Profile) -> PathBuf {
    p.home.join("launch.json")
}

pub(crate) fn channel(p: &Profile, id: &str) -> Result<PathBuf> {
    endpoint::path(&p.home, &Uuid::parse_str(id)?.simple().to_string())
}

pub fn guard(p: &Profile) -> Result<Guards> {
    ensure!(
        !lease::exists(&p.home.join(crate::machine::RUNNING))?,
        "Unexpected work guest record in disk directory"
    );
    let guards = Guards::acquire(&p.home)?;
    guards.idle(&p.home)?;
    Ok(guards)
}

impl Launch {
    fn socket(&self, p: &Profile) -> Result<PathBuf> {
        if self.location.is_some() {
            return channel(p, &self.id);
        }
        Ok(p.home
            .parent()
            .context("Missing storage root")?
            .join(".qmp")
            .join(Uuid::parse_str(&self.id)?.simple().to_string()))
    }
    fn read(p: &Profile) -> Result<Option<Self>> {
        if !lease::exists(&record(p))? {
            return Ok(None);
        }
        let launch: Self = lease::read(&record(p))?;
        ensure!(
            launch.pid > 0
                && launch.created > 0
                && Uuid::parse_str(&launch.id)?.to_string() == launch.id,
            "Invalid launch record"
        );
        if let Some(loc) = &launch.location {
            ensure!(
                loc == &lease::location(&p.home)?,
                "Foreign disk launch record"
            );
        }
        Ok(Some(launch))
    }
    fn require(&self, p: &Profile) -> Result<()> {
        ensure!(
            Self::read(p)?.as_ref() == Some(self) && birth(self.pid)? == Some(self.created),
            "QEMU process or generation changed"
        );
        Ok(())
    }
    fn monitor(&self, p: &Profile) -> Result<Qmp> {
        self.connect(p, false)
    }
    fn connect(&self, p: &Profile, force: bool) -> Result<Qmp> {
        let mut path = self.socket(p)?;
        if force && self.location.is_some() {
            path = endpoint::reserved(&path)?;
        }
        if self.location.is_some() {
            endpoint::check(&path)?;
        }
        let q = Qmp::verified(
            &path,
            self.pid,
            || self.require(p),
            Some(&self.id),
            |_| Ok(()),
        )?;
        self.require(p)?;
        Ok(q)
    }
    fn remove(&self, p: &Profile) -> Result<()> {
        ensure!(
            Self::read(p)?.as_ref() == Some(self) && birth(self.pid)? != Some(self.created),
            "Cannot confirm this launch exited"
        );
        let pending = p.home.join("starting");
        if lease::exists(&pending)? {
            platform::plain(&pending)?;
            ensure!(read_text(&pending)? == self.id, "Unexpected launch marker");
        }
        if self.location.is_some() {
            endpoint::remove_pair(&p.home, &Uuid::parse_str(&self.id)?.simple().to_string())?;
        } else {
            endpoint::remove_socket(&self.socket(p)?)?;
        }
        if lease::exists(&pending)? {
            fs::remove_file(pending)?;
        }
        ensure!(
            Self::read(p)?.as_ref() == Some(self),
            "Launch changed during cleanup"
        );
        Ok(fs::remove_file(record(p))?)
    }
}

pub fn status(p: &Profile) -> Result<Live> {
    ensure!(
        !lease::exists(&p.home.join(crate::machine::RUNNING))?,
        "Conflicting work guest record"
    );
    let mut live = Live::new(Phase::Stopped);
    crate::machine::occupation(&p.home, &mut live)?;
    let pending = lease::exists(&p.home.join("starting"))?;
    let Some(r) = Launch::read(p)? else {
        if pending {
            live.state = Phase::RecoveryRequired;
        }
        return Ok(live);
    };
    live.launch = Some(r.id.clone());
    if birth(r.pid)? != Some(r.created) {
        if !r.shutting_down || pending {
            live.state = Phase::RecoveryRequired;
        }
        live.detail = Some("Exited disk instance. Recover to release retained records".into());
        return Ok(live);
    }
    live.pid = Some(r.pid);
    live.state = if r.shutting_down {
        Phase::Stopping
    } else {
        match r
            .monitor(p)
            .and_then(|mut q| q.execute("query-status", json!({})))
        {
            Ok(reply) => {
                live.qmp_ready = Some(true);
                if reply["running"].as_bool().context("Missing QEMU state")? {
                    Phase::Running
                } else {
                    Phase::Paused
                }
            }
            Err(error) => {
                live.qmp_ready = Some(false);
                live.detail = Some(format!("QMP unavailable · {error}"));
                Phase::Unknown
            }
        }
    };
    Ok(live)
}

pub fn recover(p: &Profile, d: &Value, expected: Option<&str>) -> Result<()> {
    let Some(r) = Launch::read(p)? else {
        ensure!(
            expected.is_none() && !lease::exists(&p.home.join("starting"))?,
            "Unconfirmed launch. Preserve the starting marker for inspection"
        );
        return Ok(());
    };
    ensure!(
        expected.is_none_or(|id| id == r.id) && birth(r.pid)? != Some(r.created),
        "Guest is active or launch changed"
    );
    crate::storage::generic(p, d, false)?;
    r.remove(p)
}

pub fn start(p: &Profile, d: &Value) -> Result<String> {
    ensure!(status(p)?.state == Phase::Stopped, "Guest is not stopped");
    recover(p, d, None)?;
    let id = Uuid::new_v4().to_string();
    let socket = channel(p, &id)?;
    let plan = crate::Plan::disk(p, d, &id, socket.clone())?;
    plan.preflight()?;
    if let Some(iso) = d["installer_iso"].as_str() {
        crate::platform::plain(Path::new(iso)).context("Boot ISO unavailable")?;
    }
    crate::storage::generic(p, d, true)?;
    let mut cmd = command(&plan.executable);
    cmd.args(plan.args);
    let log = File::options()
        .append(true)
        .create(true)
        .open(p.home.join("qemu.log"))?;
    cmd.stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    crate::platform::detach(&mut cmd)?;
    let pending = p.home.join("starting");
    let simple = Uuid::parse_str(&id)?.simple().to_string();
    let location = lease::location(&p.home)?;
    endpoint::create_pair(&socket)?;
    if let Err(e) = publish(&pending, id.as_bytes(), false) {
        endpoint::remove_pair(&p.home, &simple)?;
        return Err(e);
    }
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(error) => {
            endpoint::remove_pair(&p.home, &simple)?;
            fs::remove_file(pending)?;
            return Err(error).context("Cannot launch qemu-system-x86_64");
        }
    };
    let result = (|| -> Result<String> {
        let r = Launch {
            id: id.clone(),
            location: Some(location),
            pid: child.id(),
            created: birth(child.id())?.context("QEMU exited. See qemu.log")?,
            shutting_down: false,
        };
        lease::write(&record(p), &r, false)?;
        let end = Instant::now() + Duration::from_secs(12);
        loop {
            ensure!(
                child.try_wait()?.is_none(),
                "QEMU exited during startup. See qemu.log"
            );
            ensure!(Instant::now() < end, "QMP did not appear. See qemu.log");
            if socket.try_exists()? {
                break;
            }
            thread::sleep(Duration::from_millis(35));
        }
        let mut q = r.monitor(p)?;
        ensure!(
            q.execute("query-status", json!({}))?["running"] == false,
            "Guest ran before launch publication"
        );
        lease::scope(&p.home)?;
        r.require(p)?;
        q.execute("cont", json!({}))?;
        fs::remove_file(&pending)?;
        Ok(r.id)
    })();
    if result.is_err() {
        // Still our own child handle. Never signal a PID read from disk.
        if child.try_wait()?.is_none() {
            child.kill()?;
            child.wait()?;
        }
        if let Some(r) = Launch::read(p)? {
            ensure!(
                r.id == id && r.pid == child.id(),
                "Launch changed during rollback"
            );
            r.remove(p)?;
        } else {
            endpoint::remove_pair(&p.home, &simple)?;
            ensure!(read_text(&pending)? == id, "Launch marker changed");
            fs::remove_file(pending)?;
        }
    }
    #[cfg(unix)]
    if result.is_ok() {
        // A persistent GUI must reap terminated children. A short-lived CLI
        // transfers them to init when it exits.
        thread::spawn(move || child.wait());
    }
    result
}

pub fn stop(p: &Profile, expected: &str, force: bool, wait: bool) -> Result<()> {
    let mut r = Launch::read(p)?.context("No running VM")?;
    ensure!(r.id == expected, crate::Failure::LaunchChanged);
    let power = crate::qmp::Power::prepare(force, r.connect(p, force))?;
    lease::scope(&p.home)?;
    r.require(p)?;
    r.shutting_down = true;
    lease::write(&record(p), &r, true)?;
    power.dispatch(r.pid, || {
        lease::scope(&p.home)?;
        ensure!(
            !lease::exists(&p.home.join(lease::SESSION))?
                && !lease::exists(&p.home.join(lease::TEST))?
                && !lease::pending_stop(&p.home)?,
            "Guest lease changed"
        );
        r.require(p)
    })?;
    if wait || force {
        let end = Instant::now() + Duration::from_secs(if force { 10 } else { 60 });
        while birth(r.pid)? == Some(r.created) {
            if Instant::now() >= end {
                bail!(crate::Failure::ShutdownPending);
            }
            thread::sleep(Duration::from_millis(100));
        }
        r.remove(p)?;
    }
    Ok(())
}

pub fn screenshot(p: &Profile, expected: Option<&str>) -> Result<Vec<u8>> {
    let r = Launch::read(p)?.context("Guest stopped")?;
    ensure!(
        expected.is_none_or(|id| id == r.id),
        crate::Failure::LaunchChanged
    );
    let mut q = r.monitor(p)?;
    let data = capture(&mut q, p, r.pid, r.created)?;
    r.require(p)?;
    Ok(data)
}

pub(crate) fn capture(q: &mut Qmp, p: &Profile, pid: u32, created: u64) -> Result<Vec<u8>> {
    let dir = tempfile::Builder::new()
        .prefix("screen-")
        .tempdir_in(&p.home)?;
    let image = dir.path().join("frame.png");
    q.execute("screendump", json!({"filename":image,"format":"png"}))?;
    ensure!(birth(pid)? == Some(created), "Guest exited during capture");
    let info = image.symlink_metadata()?;
    ensure!(
        info.is_file() && info.len() <= 8 * 1024 * 1024,
        "Invalid or oversized screenshot"
    );
    Ok(fs::read(image)?)
}
