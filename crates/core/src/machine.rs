//! v2 and v3 work guest records. A PID or a reachable socket alone never
//! authorizes a request. The monitor connection is the one used for dispatch.
use crate::{
    Live, Phase, Plan, Service, endpoint,
    lease::{self, Owner, OwnerState, SESSION, TEST},
    platform::{self, Identity},
    profile::Profile,
    qmp::Qmp,
    services,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

pub const RUNNING: &str = "running.json";
const BINDING: &str = "native-launch.json";

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Occupancy {
    Idle,
    Leased,
    Reserved,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Runtime {
    pub accelerator: Option<String>,
    qemu_runtime: String,
    cpus: u32,
    memory: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    version: u8,
    location: String,
    pub session: String,
    pub launch: String,
    pub pid: u32,
    pub identity: Identity,
    pub phase: Phase,
    pub ssh_port: u16,
    pub qmp_port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime: Option<Runtime>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    launch: String,
    session: String,
    uuid: String,
    name: String,
    #[serde(default)]
    owner: Option<EndpointOwner>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EndpointOwner {
    pid: u32,
    identity: Identity,
    location: String,
}

// An old release may have stopped a Rust launch and removed only its own
// records. Validate the retained generation before reusing its sidecar.
fn retired_binding(h: &Path) -> Result<Option<String>> {
    let file = h.join(BINDING);
    if !lease::exists(&file)? {
        return Ok(None);
    }
    let binding: Binding = lease::read(&file)?;
    ensure!(
        !lease::exists(&h.join(RUNNING))?
            && lease::valid_hex(&binding.launch, 32)
            && lease::valid_hex(&binding.session, 32)
            && binding.name.ends_with(&format!("-{}", binding.launch)),
        "Retained native launch cannot be verified"
    );
    let owner = binding.owner.context("Unknown native endpoint ownership")?;
    ensure!(
        owner.location == lease::location(h)? && owner.identity.retired(owner.pid)?,
        "Cannot confirm previous native launch exited"
    );
    Ok(Some(binding.launch))
}

pub fn reclaim_binding(h: &Path) -> Result<()> {
    if let Some(launch) = retired_binding(h)? {
        endpoint::remove_pair(h, &launch)?;
        std::fs::remove_file(h.join(BINDING))?;
    }
    Ok(())
}

impl Record {
    pub fn new(p: &Profile, plan: &Plan, owner: &Owner, launch: &str, pid: u32) -> Result<Self> {
        Ok(Self {
            version: 3,
            location: lease::location(&p.home)?,
            session: owner.token.clone(),
            launch: launch.into(),
            pid,
            identity: platform::identity(pid)?,
            phase: Phase::Booting,
            ssh_port: p.ssh.context("Missing SSH port")?,
            qmp_port: p.qmp,
            runtime: Some(Runtime {
                accelerator: plan.accelerator.clone(),
                qemu_runtime: plan.runtime.clone(),
                cpus: p.cpus,
                memory: p.memory,
            }),
        })
    }

    pub fn read(h: &Path) -> Result<Option<Self>> {
        let path = h.join(RUNNING);
        if !lease::exists(&path)? {
            return Ok(None);
        }
        let value: Value = lease::read(&path)?;
        ensure!(
            value.get("version").is_some(),
            "Legacy supervised guest. Use the original supervisor before upgrading"
        );
        let r: Self = serde_json::from_value(value.clone()).context("Invalid running.json")?;
        ensure!(
            value == serde_json::to_value(&r)?
                && r.location == lease::location(h)?
                && lease::valid_hex(&r.session, 32)
                && lease::valid_hex(&r.launch, 32)
                && r.pid > 0
                && r.ssh_port > 0
                && r.qmp_port.is_none_or(|n| n >= 1024 && n != r.ssh_port)
                && matches!(
                    r.phase,
                    Phase::Booting | Phase::Ready | Phase::Stopping | Phase::RuntimeUncertain
                )
                && match (&r.runtime, r.version) {
                    (None, 2) => true,
                    (Some(rt), 3) =>
                        rt.cpus > 0
                            && rt.memory > 0
                            && rt.accelerator.as_ref().is_none_or(|s| s
                                .as_bytes()
                                .first()
                                .is_some_and(u8::is_ascii_lowercase)
                                && s.bytes().all(|b| b.is_ascii_lowercase()
                                    || b.is_ascii_digit()
                                    || b == b'-'
                                    || b == b'_')),
                    _ => false,
                },
            "Invalid or foreign running.json. Inspect retained ownership"
        );
        r.identity.validate()?;
        Ok(Some(r))
    }

    pub fn publish(&self, h: &Path, plan: &Plan) -> Result<()> {
        let binding = Binding {
            launch: self.launch.clone(),
            session: self.session.clone(),
            uuid: plan.uuid.clone(),
            name: plan.name.clone(),
            owner: Some(EndpointOwner {
                pid: self.pid,
                identity: self.identity.clone(),
                location: self.location.clone(),
            }),
        };
        lease::write(&h.join(BINDING), &binding, false)?;
        lease::write(&h.join(RUNNING), self, false)
    }
    pub fn require(&self, h: &Path) -> Result<()> {
        ensure!(
            Self::read(h)?.as_ref() == Some(self),
            crate::Failure::LaunchChanged
        );
        self.identity.verify(self.pid)
    }
    pub fn transition(&mut self, h: &Path, phase: Phase) -> Result<()> {
        self.require(h)?;
        lease::scope(h)?;
        let next = Self {
            phase,
            ..self.clone()
        };
        lease::write(&h.join(RUNNING), &next, true)?;
        *self = next;
        Ok(())
    }
    pub fn monitor(&self, h: &Path) -> Result<Qmp> {
        self.connect(h, false)
    }
    pub fn connect(&self, h: &Path, force: bool) -> Result<Qmp> {
        let mut socket = endpoint::path(h, &self.launch)?;
        let file = h.join(BINDING);
        let binding = if lease::exists(&file)? {
            let binding: Binding = lease::read(&file)?;
            (binding.launch == self.launch).then_some(binding)
        } else {
            None
        };
        if binding.is_none() {
            ensure!(
                !lease::exists(&endpoint::reserved(&socket)?)?,
                "Missing native launch binding"
            );
        }
        if let Some(b) = &binding {
            ensure!(
                b.session == self.session && b.name.ends_with(&format!("-{}", self.launch)),
                "Invalid native launch binding"
            );
        }
        if let Some(owner) = binding.as_ref().and_then(|b| b.owner.as_ref()) {
            ensure!(
                owner.pid == self.pid
                    && owner.identity == self.identity
                    && owner.location == self.location,
                "Conflicting native endpoint ownership"
            );
            if force {
                socket = endpoint::reserved(&socket)?;
            }
        }
        endpoint::check(&socket)?;
        let q = Qmp::verified(
            &socket,
            self.pid,
            || self.require(h),
            binding.as_ref().map(|b| b.uuid.as_str()),
            |q| {
                let name = q.execute("query-name", json!({}))?;
                if let Some(b) = &binding {
                    ensure!(name["name"] == b.name, "QMP launch generation changed");
                } else {
                    // Python launches use no per-boot UUID. They are bound by the unique
                    // socket, location and native identity. Never downgrade a Rust launch.
                    ensure!(
                        !name["name"]
                            .as_str()
                            .is_some_and(|s| s.ends_with(&self.launch)),
                        "Missing native launch binding"
                    );
                }
                Ok(())
            },
        )?;
        self.require(h)?;
        Ok(q)
    }
    pub fn running(&self, h: &Path) -> Result<bool> {
        let reply = self.monitor(h)?.execute("query-status", json!({}))?;
        self.require(h)?;
        reply["running"].as_bool().context("Invalid QEMU status")
    }
    pub fn exited(&self) -> Result<bool> {
        self.identity.retired(self.pid)
    }

    pub fn remove(&self, h: &Path) -> Result<()> {
        ensure!(
            self.exited()? && Self::read(h)?.as_ref() == Some(self),
            "Cannot confirm this launch exited"
        );
        let file = h.join(BINDING);
        if lease::exists(&file)? {
            let b: Binding = lease::read(&file)?;
            if b.launch == self.launch {
                ensure!(b.session == self.session, "Binding session changed");
                if let Some(owner) = b.owner {
                    ensure!(
                        owner.pid == self.pid
                            && owner.identity == self.identity
                            && owner.location == self.location,
                        "Invalid endpoint owner"
                    );
                    endpoint::remove_pair(h, &self.launch)?;
                }
                std::fs::remove_file(file)?;
            }
        }
        ensure!(
            !lease::exists(&endpoint::reserved(&endpoint::path(h, &self.launch)?)?)?,
            "Unverified reserved monitor. Inspect native launch binding"
        );
        endpoint::remove(h, &self.launch)?;
        ensure!(
            Self::read(h)?.as_ref() == Some(self),
            "Launch changed during recovery"
        );
        std::fs::remove_file(h.join(RUNNING))?;
        Ok(())
    }
}

pub fn occupation(h: &Path, live: &mut Live) -> Result<()> {
    live.dedicated = lease::exists(&h.join("dedicated.json"))?;
    let reservation = lease::scope(h);
    let authorized = reservation.is_ok();
    let uncertain = reservation.as_ref().is_err_and(|err| {
        !matches!(
            err.downcast_ref::<crate::Failure>(),
            Some(crate::Failure::ScopeDenied)
        )
    });
    let launcher = Owner::status(&h.join(SESSION));
    let test = Owner::status(&h.join(TEST));
    live.launcher_owner = Some(launcher);
    live.test_owner = Some(test);
    let stop = lease::pending_stop(h)?;
    live.occupancy = Some(
        if stop
            || uncertain
            || [launcher, test]
                .iter()
                .any(|s| !matches!(s, OwnerState::Absent | OwnerState::Active))
        {
            Occupancy::Unknown
        } else if launcher == OwnerState::Active || test == OwnerState::Active {
            Occupancy::Leased
        } else if live.dedicated {
            Occupancy::Reserved
        } else {
            Occupancy::Idle
        },
    );
    live.busy =
        !authorized || !matches!(live.occupancy, Some(Occupancy::Idle | Occupancy::Reserved));
    if let Err(error) = reservation {
        live.detail = Some(error.to_string());
    }
    Ok(())
}

fn starting_services(live: &mut Live) {
    live.ssh_status = Some(Service::Starting);
    if live.service_status != Some(Service::Disabled) {
        live.service_status = Some(Service::Starting);
    }
}

pub fn status(p: &Profile) -> Result<Live> {
    let h = &p.home;
    let mut live = Live::new(Phase::Stopped);
    occupation(h, &mut live)?;
    live.ssh_status = Some(Service::Unknown);
    live.service_status = Some(if p.service.is_some() {
        Service::Unknown
    } else {
        Service::Disabled
    });
    let Some(r) = Record::read(h)? else {
        if live.launcher_owner == Some(OwnerState::Active) {
            starting_services(&mut live);
            live.state = if lease::exists(&h.join("installation.json"))? {
                Phase::Starting
            } else {
                Phase::Installing
            }
        } else if live.occupancy == Some(Occupancy::Unknown)
            || live.test_owner == Some(OwnerState::Active)
            || lease::exists(&h.join(crate::storage::PENDING))?
        {
            live.state = Phase::RecoveryRequired;
        } else {
            // A missing legacy record alone does not establish that the last
            // known owner exited. Keep status and edit admission consistent.
            retired_binding(h)?;
        }
        return Ok(live);
    };
    live.launch = Some(r.launch.clone());
    live.accelerator = r.runtime.as_ref().and_then(|rt| rt.accelerator.clone());
    if r.exited()? {
        live.state = if r.phase == Phase::Stopping && !live.busy {
            Phase::Stopped
        } else {
            Phase::RecoveryRequired
        };
        live.detail = Some("Exited guest record retained. Recover before reuse".into());
        return Ok(live);
    }
    r.identity.verify(r.pid)?;
    live.pid = Some(r.pid);
    if let Some(owner) = Owner::load(&h.join(SESSION))? {
        ensure!(
            owner.matches(&r.session, &r.launch),
            "Conflicting launch lease"
        );
    }
    let active = match r.running(h) {
        Ok(active) => {
            live.qmp_ready = Some(true);
            active
        }
        Err(err) => {
            live.qmp_ready = Some(false);
            live.state = if r.phase == Phase::Stopping {
                Phase::Stopping
            } else {
                Phase::Unknown
            };
            live.detail = Some(format!("QMP unavailable · {err}"));
            return Ok(live);
        }
    };
    live.state = match r.phase {
        Phase::Booting if live.launcher_owner != Some(OwnerState::Active) => {
            Phase::RecoveryRequired
        }
        Phase::Ready | Phase::Booting if !active => Phase::Paused,
        phase => phase,
    };
    if live.state == Phase::Booting {
        starting_services(&mut live);
    }
    if live.state == Phase::Ready {
        let ssh = if platform::listeners(r.pid).is_ok_and(|ports| ports.contains(&r.ssh_port)) {
            services::banner(r.ssh_port)
        } else {
            Service::Unreachable
        };
        live.ssh_ready = Some(ssh == Service::Protocol);
        live.ssh_status = Some(ssh);
        if let Some(port) = p.service {
            let health = services::endpoint(port, false);
            live.service_ready = Some(health == Service::Ready);
            live.service_status = Some(health);
        }
        r.require(h)?;
    } else if r.phase == Phase::Booting {
        live.ssh_status = Some(Service::Starting);
        if p.service.is_some() {
            live.service_status = Some(Service::Starting);
        }
    }
    Ok(live)
}
