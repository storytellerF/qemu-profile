//! Positive completion evidence for abandoned test owners. No task is replayed.
//! Remote reports and ambiguous submissions remain reserved for guest recover.
use crate::{
    Catalog, Phase, installation,
    lease::{self, Owner, TEST},
    machine::Record,
    platform,
    profile::Profile,
    registry,
    services::Ssh,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::time::Duration;

// Run *inside Ubuntu*. Keep shared dpkg locks from audit through enumeration.
// A root-owned marker disambiguates a command lost before submission.
const APT: &str = r#"import fcntl,os,stat,subprocess,sys
m=os.lstat("/run/qemu-guests-apt."+sys.argv[1])
if m.st_uid!=0 or not stat.S_ISDIR(m.st_mode) or stat.S_IMODE(m.st_mode)!=0o700:
    sys.exit(1)
locks=[open("/var/lib/dpkg/"+name,"rb") for name in ("lock-frontend","lock")]
for f in locks:
    fcntl.lockf(f,fcntl.LOCK_SH|fcntl.LOCK_NB)
if subprocess.check_output(["/usr/bin/dpkg","--audit"]):
    sys.exit(1)
sys.stdout.buffer.write(subprocess.check_output(
    ["/usr/bin/dpkg-query","-W",r"-f=${Package}\t${Architecture}\t${Status}\n"]))
"#;

fn inventory(data: &[u8], requested: &[Value]) -> Result<()> {
    let mut installed = std::collections::HashSet::new();
    for line in std::str::from_utf8(data)?.lines() {
        let fields: Vec<_> = line.split('\t').collect();
        let [name, arch, status] = fields.as_slice() else {
            bail!("Invalid guest package inventory");
        };
        if matches!(*arch, "amd64" | "all")
            && matches!(*status, "install ok installed" | "hold ok installed")
        {
            installed.insert(*name);
        }
    }
    ensure!(
        !requested.is_empty()
            && requested.iter().all(|v| v.as_str().is_some_and(|name| {
                installation::valid_package(name) && installed.contains(name)
            })),
        "Guest package transaction unconfirmed"
    );
    Ok(())
}

fn command(work: &Value, token: &str) -> Result<String> {
    ensure!(lease::valid_hex(token, 32), "Invalid lease token");
    let root = format!("/tmp/qemu-test.{token}");
    let proof = match work["kind"].as_str() {
        Some("native-staging") => {
            format!(r#"test -d {root} && test "$(stat -c %u -- {root})" = "$(id -u)""#)
        }
        Some("native-cleanup") => format!("! test -e {root}"),
        Some("apt") => {
            return Ok(format!("sudo -n /usr/bin/python3 -I -B -c '{APT}' {token}"));
        }
        _ => bail!("Unresolved work or uncollected reports. Use explicit guest recover"),
    };
    Ok(format!(
        r#"! test -L {root} && {proof} && units=$(systemctl --user list-units --all --no-legend --plain qemu-test-{token}.service) && test -z "$units" && printf done"#
    ))
}

/// Called under all guards. Check the owner, session and QMP generation both
/// before and after a bounded, read-only SSH request.
pub fn live_lease(c: &Catalog, p: &Profile, d: &Value, r: &Record, owner: &Owner) -> Result<()> {
    let path = p.home.join(TEST);
    let work = owner.abandoned_work()?;
    let unchanged = || -> Result<()> {
        lease::scope(&p.home)?;
        ensure!(
            !lease::pending_stop(&p.home)?
                && Owner::load(&path)?.as_ref() == Some(owner)
                && owner.abandoned_work()? == work,
            "Guest lease changed"
        );
        r.require(&p.home)
    };
    unchanged()?;
    if work == json!({"kind":"idle"}) {
        r.monitor(&p.home)?;
    } else {
        let cmd = command(&work, &owner.token)?;
        let packages = if work["kind"] == "apt" {
            Some(
                work["packages"]
                    .as_array()
                    .context("Missing package list")?,
            )
        } else {
            None
        };
        ensure!(
            p.os == "ubuntu"
                && work
                    .as_object()
                    .is_some_and(|o| o.len() == if packages.is_some() { 4 } else { 3 })
                && work["user"] == installation::user(d)?
                && work["session"] == r.session
                && (r.phase == Phase::Ready
                    || (packages.is_some()
                        && matches!(r.phase, Phase::Booting | Phase::RuntimeUncertain))),
            "Guest session mismatch or retained task evidence"
        );
        let verify = || -> Result<()> {
            let item = registry::current(c, p)?.context("Missing original registration")?;
            ensure!(
                p.ssh == Some(r.ssh_port)
                    && item["ssh_port"] == r.ssh_port
                    && r.running(&p.home)?
                    && platform::listeners(r.pid)?.contains(&r.ssh_port)
                    && installation::check(p, d)?,
                "Cannot verify original running guest"
            );
            unchanged()
        };
        verify()?;
        let output = Ssh::open(p, d, false)?.probe(&cmd, Duration::from_secs(15))?;
        if let Some(packages) = packages {
            inventory(&output, packages)?;
        } else {
            ensure!(output == b"done", "Task completion unconfirmed");
        }
        verify()?;
    }
    unchanged()?;
    owner.retire(&path)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn evidence_never_replays_native_tasks_or_accepts_partial_packages() {
        let token = lease::token();
        assert!(command(&json!({"kind":"native"}), &token).is_err());
        assert!(command(&json!({"kind":"apt"}), "invalid").is_err());
        assert!(!APT.contains('\''));
        let data = b"curl\tamd64\tinstall ok installed\nother\tarm64\tinstall ok installed\nlib-x\tall\thold ok installed\n";
        inventory(data, &[json!("curl"), json!("lib-x")]).unwrap();
        assert!(inventory(data, &[json!("other")]).is_err());
        assert!(inventory(data, &[json!("lib-x"), json!("missing")]).is_err());
        assert!(inventory(data, &[]).is_err());
        assert!(inventory(b"bad\n", &[json!("bad")]).is_err());
    }
}
