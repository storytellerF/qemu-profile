//! Clone a stopped generic disk or provision a new identity from a reviewed
//! template. Never use an installed work machine as a template.
use crate::{
    Catalog, Engine, Phase, Plan, command, installation,
    lease::{self, exists},
    lock, native, plan, platform, private_dir, publish, registry, services,
    storage::{self, DISK, LAYER},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum CloneMode {
    Full,
    Linked,
}

fn stage(home: &Path) -> Result<(tempfile::TempDir, std::path::PathBuf)> {
    ensure!(!exists(home)?, "Clone destination already exists");
    let parent = home.parent().context("Missing clone parent")?;
    private_dir(parent)?;
    let temp = tempfile::Builder::new()
        .prefix(".clone-")
        .tempdir_in(parent)?;
    let dir = temp.path().join("vm");
    platform::private_new(&dir)?;
    Ok((temp, dir))
}

impl Catalog {
    /// Clone the VM's closed disk, not its control state. Linked mode shares
    /// only the original backing image. It never backs onto a writable leaf.
    pub fn clone_disk(
        &self,
        source: &str,
        target: &str,
        mode: CloneMode,
        revision: Option<&str>,
    ) -> Result<String> {
        let id = self.find(source)?.profile.id;
        let _guard = self.operation_lock(&id)?;
        let entry = self.find(&id)?;
        let p = &entry.profile;
        ensure!(
            p.engine == Engine::Disk,
            "Work guests require a reviewed, identity-free template"
        );
        let mut doc = entry.document.context("Missing source profile")?;
        ensure!(
            revision.is_none_or(|r| doc.revision.as_deref() == Some(r)),
            crate::Failure::RevisionChanged
        );
        ensure!(p.home.is_dir(), "No source disk");
        let _leases = native::guard(p)?;
        ensure!(
            native::status(p)?.state == Phase::Stopped,
            "Stop the source before cloning"
        );
        let size = storage::generic(p, &doc.data, false)?;
        let source = p.home.join(DISK);
        let before = storage::fingerprint(&source)?;
        let base = doc.data["disk_image"]
            .as_str()
            .map(Path::new)
            .map(storage::fingerprint)
            .transpose()?;
        doc.data["name"] = json!(target);
        doc.revision = None;
        if mode == CloneMode::Full {
            let obj = doc.data.as_object_mut().context("Invalid source profile")?;
            obj.remove("disk_image");
            obj.insert("format".into(), json!("qcow2"));
            // The original base may be sector-aligned rather than MiB-aligned.
            obj.remove("disk_size");
            if size % (1 << 20) == 0 {
                obj.insert("disk_size".into(), json!(format!("{}M", size >> 20)));
            }
        } else {
            ensure!(
                base.is_some(),
                "Linked cloning requires an existing shared base image"
            );
        }
        let (_, dest) = self.prepare(doc.clone(), None)?;
        // Give the clone its own stable locally administered unicast MAC.
        let id = &dest.id;
        doc.data["mac_address"] =
            json!(format!("52:54:00:{}:{}:{}", &id[..2], &id[2..4], &id[4..6]));
        let _target = self.operation_lock(&dest.id)?;
        let (_temp, dir) = stage(&dest.home)?;
        let disk = dir.join(DISK);
        match mode {
            CloneMode::Full => {
                storage::run(
                    command("qemu-img")
                        .args(["convert", "-q", "-f", "qcow2", "-O", "qcow2"])
                        .arg(&source)
                        .arg(&disk),
                    "convert",
                )?;
            }
            CloneMode::Linked => {
                fs::copy(&source, &disk)?;
                ensure!(
                    Some(storage::fingerprint(Path::new(
                        doc.data["disk_image"]
                            .as_str()
                            .context("Missing backing image")?
                    ))?) == base,
                    "Backing image changed"
                );
            }
        }
        let mut staged = dest.clone();
        staged.home = dir.clone();
        ensure!(
            disk.is_file() && storage::generic(&staged, &doc.data, true)? == size,
            "Clone capacity mismatch"
        );
        storage::run(
            command("qemu-img")
                .args(["compare", "-q", "-f", "qcow2", "-F", "qcow2"])
                .arg(&source)
                .arg(&disk),
            "compare",
        )?;
        let _writer = lock(&self.root.join("catalog.lock"))?;
        let (doc, verified) = self.prepare(doc, None)?;
        ensure!(
            verified.id == dest.id
                && !exists(&dest.home)?
                && !exists(&self.path(&dest))?
                && storage::fingerprint(&source)? == before
                && native::status(p)?.state == Phase::Stopped,
            "Clone source or destination changed"
        );
        platform::move_new(&dir, &dest.home)?;
        publish(&self.path(&dest), doc.text()?.as_bytes(), false)
            .context("Clone disk preserved but profile publication failed")?;
        Ok(dest.id)
    }

    /// The target is an already-reviewed, saved profile with an unused
    /// state_dir. Only a future authenticated startup issues installed.json.
    pub fn provision(
        &self,
        template: &Path,
        target: &str,
        adapter: Option<&Path>,
        revision: Option<&str>,
    ) -> Result<String> {
        let id = self.find(target)?.profile.id;
        let _guard = self.operation_lock(&id)?;
        let entry = self.find(&id)?;
        let p = &entry.profile;
        let doc = entry
            .document
            .context("Import a new target profile first")?;
        ensure!(
            revision.is_none_or(|r| doc.revision.as_deref() == Some(r)),
            crate::Failure::RevisionChanged
        );
        let d = &doc.data;
        ensure!(
            p.engine == Engine::Work && p.kind(d).native(),
            "Expected a native Windows or Ubuntu target"
        );
        ensure!(
            !exists(&p.home)? && registry::current(self, p)?.is_none(),
            "Clone needs a new state directory and registration"
        );
        ensure!(
            p.os != "ubuntu" || !services::custom(d),
            "Ubuntu clones require built-in acceptance"
        );
        ensure!(
            p.os == "ubuntu" || adapter.is_some(),
            "Windows requires an explicit reviewed offline specialization adapter"
        );
        Plan::work(p, d, &lease::token(), false)?;
        let root = dunce::canonicalize(template)?;
        let source: Value = lease::read(&root.join("template.json"))?;
        let base = storage::base(&source, true)?;
        let req = source.get("requirements");
        ensure!(
            base.parent() == Some(root.as_path())
                && source["installation"] == installation::receipt(p, d, req)?
                && source["user"] == installation::user(d)?,
            "Template installation or account mismatch"
        );
        let size = storage::bytes(p.disk_size.as_deref().context("Missing disk size")?)?;
        ensure!(
            source["virtual_size"] == size && storage::info(d, &base, "qcow2", None)? == size,
            "Template disk size mismatch"
        );
        let distinct = || -> Result<()> {
            let ports = [p.ssh, p.qmp, p.service]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>();
            let original: Vec<u16> = serde_json::from_value(source["source_ports"].clone())?;
            ensure!(
                source["source_name"]
                    .as_str()
                    .is_some_and(|s| !p.name.eq_ignore_ascii_case(s))
                    && ports.iter().all(|v| !original.contains(v)),
                "Use a new name and independent ports"
            );
            self.check_clone_ports(p)?;
            plan::check_ports(ports)
        };
        distinct()?;
        let key = d["access_key"].as_str().context("Missing clone key")?;
        let private = russh::keys::load_secret_key(key, None)
            .map_err(|_| anyhow::anyhow!("Invalid clone access key"))?;
        let public = russh::keys::load_public_key(format!("{key}.pub"))
            .context("Missing clone public key")?;
        ensure!(
            public.algorithm() == russh::keys::Algorithm::Ed25519
                && private.public_key().key_data() == public.key_data(),
            "Use a matching Ed25519 key pair"
        );
        let public = public
            .to_openssh()?
            .split_whitespace()
            .take(2)
            .collect::<Vec<_>>()
            .join(" ");
        let user = json!({"name":installation::user(d)?,"ssh_authorized_keys":[public]});
        let token = lease::token();
        let instance = json!({"instance-id":token,"local-hostname":p.name});
        let (_temp, dir) = stage(&p.home)?;
        let home = dir.as_path();
        let disk = home.join(DISK);
        storage::overlay(d, &base, "qcow2", &disk)?;
        let mut record = json!({"version":1,"mode":"clone","binding":storage::binding(p),"instance":token,"guest":home,"base":base,"virtual_size":size,"fingerprint":source["fingerprint"],"sha256":source["sha256"]});
        if p.os == "ubuntu" {
            seed(home, &instance, &user)?;
            record["seed_sha256"] = json!(crate::checksum(&home.join("seed.iso"))?);
        }
        if let Some(program) = adapter {
            specialize(program, &p.os, home, instance, user)?;
        }
        record["leaf"] = storage::file_id(&disk)?;
        if let Some(req) = req {
            lease::write(&home.join("runtime-requirements.json"), req, false)?;
        }
        lease::write(&home.join(LAYER), &record, false)?;
        lease::write(
            &home.join("installation.json"),
            &source["installation"],
            false,
        )?;
        let mut staged = p.clone();
        staged.home = home.to_owned();
        Plan::work(&staged, d, &lease::token(), false)?;
        ensure!(
            !installation::check(&staged, d)?,
            "Unexpected installation receipt"
        );
        for name in [
            "running.json",
            "session.lock",
            "test-environment.lock",
            "known_hosts",
            "dedicated.json",
            "launch.json",
            "stop.lock",
        ] {
            ensure!(
                !exists(&home.join(name))?,
                "Unexpected inherited instance state"
            );
        }
        storage::work(&staged, d)?;
        record["guest"] = json!(p.home);
        lease::write(&home.join(LAYER), &record, true)?;
        let _writer = lock(&self.root.join("catalog.lock"))?;
        distinct()?;
        registry::write(self, p, true, Some(home))?;
        Ok(id)
    }
}

fn seed(home: &Path, instance: &Value, user: &Value) -> Result<()> {
    let dir = home.join("seed");
    platform::private_new(&dir)?;
    lease::write(&dir.join("meta-data"), instance, false)?;
    let data = json!({"users":[user],"ssh_pwauth":false,"ssh_deletekeys":true});
    publish(
        &dir.join("user-data"),
        format!("#cloud-config\n{data}\n").as_bytes(),
        false,
    )?;
    let options = libmkiso::IsoOptions {
        volume_label: "CIDATA".into(),
        joliet: true,
        rock_ridge: true,
        filename_policy: libmkiso::FilenamePolicy::Mangle,
        ..Default::default()
    };
    libmkiso::write_iso9660_with_options(&dir, &home.join("seed.iso"), &options)?;
    Ok(())
}

fn specialize(
    program: &Path,
    os: &str,
    home: &Path,
    mut instance: Value,
    user: Value,
) -> Result<()> {
    let program = dunce::canonicalize(program)?;
    platform::plain(&program)?;
    ensure!(
        !cfg!(windows)
            || program
                .extension()
                .is_some_and(|v| v.eq_ignore_ascii_case("exe")),
        "Use a native Windows adapter. Python adapters require guest clone"
    );
    instance["user"] = user;
    let request = home.join("instance.json");
    lease::write(&request, &instance, false)?;
    let mut output = tempfile::tempfile()?;
    let mut child = command(program)
        .current_dir(home)
        .arg(os)
        .arg(home.join(DISK))
        .arg(request)
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(Stdio::null())
        .spawn()?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "Offline specialization failed");
            break;
        }
        if start.elapsed() > Duration::from_secs(3600) {
            child.kill()?;
            child.wait()?;
            anyhow::bail!("Offline specialization timed out")
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    use std::io::Seek;
    ensure!(output.metadata()?.len() <= 4096, "Invalid adapter response");
    output.rewind()?;
    let result: Value = serde_json::from_reader(output)?;
    ensure!(
        result == json!({"version":1,"os":os,"instance-id":instance["instance-id"]}),
        "Adapter did not confirm clone identity"
    );
    Ok(())
}
