//! Lifecycle transaction for installed work guests. The caller holds the catalog
//! operation lock. Interoperate with old launchers using the original three guards.
use crate::{
    Action, Catalog, Phase, Plan, Request, command, endpoint, installation,
    lease::{self, Guards, Owner, OwnerState, SESSION, TEST, exists},
    machine::{RUNNING, Record},
    plan::check_ports,
    platform,
    profile::Profile,
    registry,
    services::{Acceptance, Ssh},
    storage,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    fs::File,
    path::Path,
    process::{Child, Stdio},
    thread,
    time::{Duration, Instant},
};

pub fn execute(c: &Catalog, p: &Profile, d: &Value, request: &Request) -> Result<Option<String>> {
    ensure!(
        request.requirements.is_none(),
        "Changing runtime requirements needs explicit guest run --requirements"
    );
    let h = &p.home;
    ensure!(
        h.is_dir(),
        "No installed guest. Install the VM or import the original state directory"
    );
    let guards = Guards::acquire(h)?;
    let current = Record::read(h)?;
    if let Some(expected) = request.launch.as_deref() {
        ensure!(
            current.as_ref().is_some_and(|r| r.launch == expected),
            crate::Failure::LaunchChanged
        );
    }
    match request.action {
        Action::Recover => {
            if let Some(r) = &current
                && !r.exited()?
            {
                let owner = abandoned_launcher(h, Some(r))?;
                let test = Owner::load(&h.join(TEST))?;
                ensure!(
                    test.is_some() || (r.phase == Phase::Ready && owner.is_some()),
                    "Guest still running. Use an explicit stop for a verified launch"
                );
                if let Some(test) = &test {
                    crate::recovery::live_lease(c, p, d, r, test)?;
                }
                if let Some(owner) = owner
                    && r.phase == Phase::Ready
                {
                    lease::scope(h)?;
                    r.monitor(h)?;
                    owner.retire(&h.join(SESSION))?;
                }
            } else {
                recover(c, p, current.as_ref(), &guards)?;
                if exists(&h.join(storage::PENDING))? {
                    ensure!(
                        exists(&h.join(storage::BOOTSTRAP))?
                            && installation::check(p, d)?
                            && registry::current(c, p)?.is_some_and(|v| v["clone"] != true),
                        "Unconfirmed disk initialization. Inspect the handoff journal"
                    );
                    installation::seal(p, d)?;
                    storage::work(p, d)?;
                }
            }
            return Ok(None);
        }
        Action::Start => {
            ensure!(!exists(&h.join(TEST))?, crate::Failure::LeaseRetained);
            if current.is_some() {
                recover(c, p, current.as_ref(), &guards)?;
            }
        }
        Action::Restart | Action::Stop | Action::Quit => {
            let mut r = current.context("No verified active launch")?;
            if r.exited()? {
                ensure!(
                    request.action == Action::Stop && request.wait && r.phase == Phase::Stopping,
                    "Launch exited. Use recover"
                );
                recover(c, p, Some(&r), &guards)?;
                return Ok(None);
            }
            if request.action == Action::Restart {
                ensure!(
                    r.phase != Phase::RuntimeUncertain,
                    "Resolve uncertain guest work before restart"
                );
                // Validate the next boot while the old guest can still be kept
                // running. Disk locks and occupied ports are rechecked after exit.
                ensure!(
                    installation::check(p, d)?,
                    "Finish clone acceptance before restart"
                );
                let candidate = Plan::work(p, d, &lease::token(), true)?;
                let listeners = platform::listeners(r.pid)?;
                check_ports(
                    candidate
                        .ports
                        .into_iter()
                        .chain(p.service)
                        .filter(|port| !listeners.contains(port)),
                )?;
                storage::run(
                    command(crate::plan::image_tool(d)?).arg("--version"),
                    "probe",
                )?;
                Acceptance::new(p, d, true, None)?;
            }
            stop(c, p, &mut r, request, &guards)?;
            if request.action != Action::Restart {
                return Ok(None);
            }
        }
        Action::Install => bail!("Use the installation runtime"),
    }
    guards.idle(h)?;
    crate::machine::reclaim_binding(h)?;
    let installed = installation::check(p, d)?;
    let item = registry::current(c, p)?;
    if let Some(item) = &item {
        check_ports(registry::ports(item)?)?;
    }
    let launch = lease::token();
    let plan = Plan::work(p, d, &launch, true)?;
    check_ports(plan.ports.iter().copied().chain(p.service))?;
    if exists(&h.join(storage::BOOTSTRAP))? {
        ensure!(
            installed && item.is_some_and(|i| i["clone"] != true),
            "Missing installation registration"
        );
        installation::seal(p, d)?;
    }
    let layer = storage::work(p, d)?;
    let acceptance = Acceptance::new(p, d, installed, layer.as_ref())?;
    let clone = layer.is_some_and(|v| v["mode"] == "clone");
    registry::write(c, p, clone, None)?;
    guards.idle(h)?;
    let timeout = Duration::from_secs(d["timeout"].as_u64().unwrap_or(3600));
    Startup {
        p,
        plan,
        launch,
        installed,
        acceptance,
        timeout,
    }
    .run()
    .map(Some)
}

fn ports(c: &Catalog, p: &Profile, record: Option<&Record>) -> Result<()> {
    check_ports([p.ssh, p.qmp, p.service].into_iter().flatten())?;
    if let Some(r) = record {
        check_ports(Some(r.ssh_port).into_iter().chain(r.qmp_port))?;
    }
    if let Some(item) = registry::current(c, p)? {
        check_ports(registry::ports(&item)?)?;
    }
    Ok(())
}

fn abandoned_launcher(h: &Path, record: Option<&Record>) -> Result<Option<Owner>> {
    let owner = Owner::load(&h.join(SESSION))?;
    if let Some(o) = &owner {
        ensure!(
            o.state()? == OwnerState::OwnerExited,
            "Launcher is still active or uncertain"
        );
        if let Some(r) = record {
            ensure!(
                o.matches(&r.session, &r.launch),
                "Retained launch belongs to another session"
            );
        } else {
            o.recoverable()
                .context("Launch or initialization not confirmed. Inspect retained session")?;
        }
    }
    Ok(owner)
}

fn recover(c: &Catalog, p: &Profile, record: Option<&Record>, guards: &Guards) -> Result<()> {
    let h = &p.home;
    let owner = abandoned_launcher(h, record)?;
    let test = Owner::load(&h.join(TEST))?;
    if let Some(test) = &test {
        test.recoverable()?;
    }
    if let Some(r) = record {
        ensure!(
            r.exited()?,
            "QEMU is still running. Use an explicit stop for a verified launch"
        );
    }
    ports(c, p, record)?;
    lease::scope(h)?;
    ensure!(
        Record::read(h)?.as_ref() == record && !lease::pending_stop(h)?,
        "Guest changed during recovery"
    );
    if let Some(o) = test {
        o.retire(&h.join(TEST))?;
    }
    if let Some(o) = owner {
        o.retire(&h.join(SESSION))?;
    }
    if let Some(r) = record {
        r.remove(h)?;
    }
    crate::machine::reclaim_binding(h)?;
    guards.idle(h)
}

fn stop(
    c: &Catalog,
    p: &Profile,
    r: &mut Record,
    request: &Request,
    guards: &Guards,
) -> Result<()> {
    let h = &p.home;
    let owner = abandoned_launcher(h, Some(r))?;
    ensure!(!exists(&h.join(TEST))?, crate::Failure::LeaseRetained);
    let force = request.action == Action::Quit;
    let power = crate::qmp::Power::prepare(force, r.connect(h, force))?;
    if let Some(o) = owner {
        o.retire(&h.join(SESSION))?;
    }
    guards.idle(h)?;
    r.transition(h, Phase::Stopping)?;
    power.dispatch(r.pid, || {
        guards.idle(h)?;
        r.require(h)
    })?;
    if !request.wait && !force && request.action != Action::Restart {
        return Ok(());
    }
    let deadline = Instant::now() + Duration::from_secs(if force { 15 } else { 60 });
    while !r.exited()? {
        ensure!(Instant::now() < deadline, crate::Failure::ShutdownPending);
        thread::sleep(Duration::from_millis(100));
    }
    while let Err(e) = ports(c, p, Some(r)) {
        if Instant::now() >= deadline {
            return Err(e).context("Guest exited but endpoint cleanup is pending. Retry recover");
        }
        thread::sleep(Duration::from_millis(100));
    }
    recover(c, p, Some(r), guards)
}

struct Startup<'a> {
    p: &'a Profile,
    plan: Plan,
    launch: String,
    acceptance: Acceptance,
    installed: bool,
    timeout: Duration,
}

impl Startup<'_> {
    fn run(self) -> Result<String> {
        let h = &self.p.home;
        let log = File::options()
            .append(true)
            .create(true)
            .open(h.join("qemu.log"))?;
        let mut cmd = command(&self.plan.executable);
        cmd.args(&self.plan.args)
            .current_dir(h)
            .stdin(Stdio::null())
            .stderr(log.try_clone()?)
            .stdout(log);
        platform::detach(&mut cmd)?;
        ensure!(!exists(&h.join(RUNNING))?, "Unexpected running record");
        let owner = Owner::launcher(h, &self.launch)?;
        if let Err(err) = endpoint::create_pair(&self.plan.socket) {
            owner.retire(&h.join(SESSION))?;
            return Err(err);
        }
        let mut child = match self
            .admission(&owner)
            .and_then(|()| cmd.spawn().context("Cannot launch QEMU"))
        {
            Ok(child) => child,
            Err(err) => {
                endpoint::remove_pair(h, &self.launch)?;
                owner.retire(&h.join(SESSION))?;
                return Err(err);
            }
        };
        let mut published = None;
        let mut accepted = false;
        let result = (|| -> Result<()> {
            let record = Record::new(self.p, &self.plan, &owner, &self.launch, child.id())?;
            // Store a booting record even if the controller dies waiting for the
            // monitor. Borrowers cannot use it until acceptance commits.
            record.publish(h, &self.plan)?;
            let r = published.insert(record);
            self.resume(&mut child, r)?;
            self.wait(&mut child, r, &owner)?;
            accepted = true;
            self.admission(&owner)?;
            r.require(h)?;
            ensure!(r.running(h)?, "Guest is no longer running after acceptance");
            if !self.installed {
                lease::write(&h.join("installed.json"), &json!({"os":self.p.os}), false)?;
            }
            r.transition(h, Phase::Ready)?;
            Ok(())
        })();
        if result.is_err() && !accepted {
            if let Err(err) = self.rollback(&mut child, published.as_ref(), &owner) {
                reap(child);
                return result
                    .map(|_| self.launch)
                    .context(format!("Rollback uncertain, retained evidence · {err}"));
            }
        } else {
            // Once accepted, even a failed final write must never kill the VM.
            reap(child);
            if let Some(r) = published.as_ref() {
                r.require(h)?;
            }
            owner.retire(&h.join(SESSION))?;
        }
        result?;
        Ok(self.launch)
    }

    fn admission(&self, owner: &Owner) -> Result<()> {
        let h = &self.p.home;
        lease::scope(h)?;
        ensure!(
            Owner::load(&h.join(SESSION))?.as_ref() == Some(owner)
                && !exists(&h.join(TEST))?
                && !lease::pending_stop(h)?,
            "Guest lease changed during launch"
        );
        Ok(())
    }

    fn resume(&self, child: &mut Child, r: &Record) -> Result<()> {
        let deadline = Instant::now() + self.timeout.min(Duration::from_secs(15));
        loop {
            if let Some(status) = child.try_wait()? {
                bail!("QEMU exited ({status}) before QMP. Inspect qemu.log")
            }
            ensure!(
                Instant::now() < deadline,
                "Timed out waiting for QMP. Inspect qemu.log"
            );
            if exists(&self.plan.socket)? {
                break;
            }
            thread::sleep(Duration::from_millis(30));
        }
        let mut q = r.monitor(&self.p.home)?;
        ensure!(
            q.execute("query-status", json!({}))?["running"] == false,
            "QEMU started before launch publication"
        );
        r.require(&self.p.home)?;
        lease::scope(&self.p.home)?;
        q.execute("cont", json!({}))?;
        Ok(())
    }

    fn wait(&self, child: &mut Child, r: &Record, owner: &Owner) -> Result<()> {
        let h = &self.p.home;
        let deadline = Instant::now() + self.timeout;
        let mut last = String::from("QEMU did not own its forwarded ports");
        loop {
            if let Some(status) = child.try_wait()? {
                bail!("QEMU exited ({status}) before acceptance. Inspect qemu.log")
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            ensure!(!remaining.is_zero(), "Guest acceptance timed out · {last}");
            self.admission(owner)?;
            r.require(h)?;
            let ports = platform::listeners(r.pid)?;
            if self.plan.ports.iter().all(|port| ports.contains(port)) && r.running(h)? {
                match self.acceptance.run(remaining.min(Duration::from_secs(15))) {
                    Ok(()) => return Ok(()),
                    Err(err) => {
                        let reason = format!("{err}");
                        if reason != last {
                            use std::io::Write;
                            let mut log = File::options()
                                .append(true)
                                .create(true)
                                .open(h.join("qemu.log"))?;
                            writeln!(log, "Acceptance pending · {reason}")?;
                            last = reason;
                        }
                    }
                }
            }
            thread::sleep(
                Duration::from_secs(2).min(deadline.saturating_duration_since(Instant::now())),
            );
        }
    }

    fn rollback(&self, child: &mut Child, r: Option<&Record>, owner: &Owner) -> Result<()> {
        let h = &self.p.home;
        self.admission(owner)?;
        if child.try_wait()?.is_none() {
            if let Some(r) = r {
                r.require(h)?;
            }
            child.kill()?;
            child.wait()?;
        }
        if let Some(r) = r {
            r.remove(h)?;
        } else {
            endpoint::remove_pair(h, &self.launch)?;
        }
        owner.retire(&h.join(SESSION))
    }
}

fn reap(mut child: Child) {
    #[cfg(unix)]
    thread::spawn(move || child.wait());
    #[cfg(windows)]
    let _ = child.try_wait();
}

pub fn health(p: &Profile, d: &Value, live: &mut crate::Live) -> Result<()> {
    let h = &p.home;
    let r = Record::read(h)?.context("Guest not running")?;
    ensure!(
        r.phase == Phase::Ready
            && live.launch.as_deref() == Some(&r.launch)
            && r.running(h)?
            && p.ssh == Some(r.ssh_port)
            && platform::listeners(r.pid)?.contains(&r.ssh_port),
        "No verified ready guest listener"
    );
    lease::scope(h)?;
    let service =
        Ssh::open(p, d, false)?.authenticated(p.service.is_some(), Duration::from_secs(8))?;
    r.require(h)?;
    live.ssh_status = Some(crate::Service::Ready);
    live.ssh_ready = Some(true);
    live.service_status = Some(service);
    live.service_ready = p.service.map(|_| service == crate::Service::Ready);
    Ok(())
}
