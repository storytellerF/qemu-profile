use qemu_profile_core::{Catalog, Document, PRESETS};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::TempDir;

struct Lab {
    dir: TempDir,
    c: Catalog,
}
impl Lab {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let c = Catalog {
            root: dir.path().join("lib"),
            registry: dir.path().join("reg"),
            alpine: dir.path().join("alpine"),
        };
        Self { dir, c }
    }
    fn run(&self, args: &[&str]) -> Output {
        // A cross-compiled test can run on a target host with no source checkout.
        let binary = std::env::var_os("QEMU_PROFILE_TEST_BINARY")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_qemu-profile").into());
        Command::new(binary)
            .env("QEMU_PROFILE_HOME", &self.c.root)
            .env("QEMU_GUESTS_REGISTRY_DIR", &self.c.registry)
            .env("QEMU_ALPINE_BASE_DIR", &self.c.alpine)
            .current_dir(self.dir.path())
            .args(args)
            .output()
            .unwrap()
    }
    fn ok(&self, args: &[&str]) -> Value {
        let result = self.run(args);
        assert!(
            result.status.success(),
            "{args:?} {}",
            String::from_utf8_lossy(&result.stderr)
        );
        serde_json::from_slice(&result.stdout).unwrap()
    }
    fn write(&self, path: &str, data: &Value) {
        fs::write(self.dir.path().join(path), data.to_string()).unwrap();
    }
}

fn ubuntu() -> Value {
    json!({"name":"alpha","os":"ubuntu","state_dir":"state","ssh_port":2288,
        "access_key":"k","base_image":"image","custom_extension":{"keep":true}})
}

#[test]
fn import_is_inert_and_preserves_extensions_and_relative_paths() {
    let lab = Lab::new();
    let mut d = ubuntu();
    d["acceptance"] = json!(["never-run-during-import"]);
    let source = lab.dir.path().join("config");
    fs::create_dir(&source).unwrap();
    lab.write("config/in.json", &d);
    let before = fs::read(source.join("in.json")).unwrap();
    let id = lab.ok(&["import", "config/in.json", "--json"])["id"].clone();
    assert_eq!(lab.ok(&["list", "--json"])["machines"][0]["id"], id);
    let saved = lab.ok(&["show", "alpha"]);
    assert_eq!(saved["custom_extension"], d["custom_extension"]);
    let image = Path::new(saved["base_image"].as_str().unwrap());
    assert!(image.is_absolute());
    assert_eq!(image.file_name().unwrap(), "image");
    // Windows TEMP can use a short directory alias. The image itself need not exist.
    assert_eq!(
        fs::canonicalize(image.parent().unwrap()).unwrap(),
        fs::canonicalize(&source).unwrap()
    );
    assert!(!source.join("state").exists());
    assert!(!lab.dir.path().join("state").exists());
    assert_eq!(fs::read(source.join("in.json")).unwrap(), before);
    assert!(!lab.run(&["import", "config/in.json"]).status.success());
}

#[test]
fn alpine_import_rejects_shell_expansion_and_unknown_controls() {
    let lab = Lab::new();
    for line in [
        "VM_NAME=$(echo injected)",
        "PATH=other",
        "VM_NAME=..",
        "FORCE=true",
        "VM_NAME=a\nVM_NAME=b",
    ] {
        fs::write(lab.dir.path().join("bad.profile"), line).unwrap();
        assert!(!lab.run(&["import", "bad.profile"]).status.success());
        assert!(!lab.c.root.join("profiles").exists());
    }
}

#[test]
fn alpine_id_survives_reopening_an_aliased_base() {
    let mut lab = Lab::new();
    fs::create_dir_all(lab.c.alpine.join("alias")).unwrap();
    lab.c.alpine = lab.c.alpine.join("alias").join("..");
    let draft = lab.c.draft("alpine", "containers").unwrap();
    let id = lab.c.save(draft, None).unwrap();
    assert_eq!(lab.ok(&["status", "containers"])["id"], id);
}

#[test]
fn alpine_network_uses_the_validated_profile_and_never_guesses_forwarding_on_discovery() {
    let lab = Lab::new();
    fs::create_dir_all(lab.c.alpine.join("vms/alpine-docker")).unwrap();
    let discovered = lab.ok(&["list", "--json"]);
    let machine = &discovered["machines"][0];
    assert_eq!(machine["engine"], "alpine");
    assert!(machine.get("alpineNetwork").is_none());

    let mut d = lab.c.draft("alpine", "containers").unwrap();
    d.data["PORT_FORWARD"] = json!("8011:80,8033:443");
    d.data["TESTCONTAINERS_PORT_START"] = json!("25000");
    d.data["TESTCONTAINERS_PORT_END"] = json!("auto");
    let preview = serde_json::to_value(lab.c.preview(d.clone(), None).unwrap()).unwrap();
    assert_eq!(
        preview["alpineNetwork"],
        json!({
            "testcontainersStart": 25000, "testcontainersEnd": 25127,
            "forwards": [[8011, 80], [8033, 443]]
        })
    );
    d.data["TESTCONTAINERS_PORT_END"] = json!("25007");
    d.data["PORT_FORWARD"] = json!("");
    lab.c.save(d, None).unwrap();
    let managed = lab.ok(&["status", "containers"]);
    assert_eq!(managed["alpineNetwork"]["testcontainersEnd"], 25007);
    assert_eq!(managed["alpineNetwork"]["forwards"], json!([]));
    assert!(managed.get("data").is_none());
}

#[test]
fn all_presets_save_without_creating_instance_data() {
    for p in PRESETS {
        let lab = Lab::new();
        let draft = lab.c.draft(p.id, "work").unwrap();
        let id = lab.c.save(draft, None).unwrap();
        let saved = lab.c.document(&id).unwrap();
        assert_eq!(saved.engine, p.engine);
        assert!(!lab.c.root.join("machines").exists());
        assert!(!lab.c.root.join("disks").exists());
        assert!(!lab.c.alpine.exists());
    }
}

#[test]
fn independent_drafts_skip_assigned_ports_and_fail_on_internal_collision() {
    let lab = Lab::new();
    let d1 = lab.c.draft("windows", "one").unwrap();
    let port = d1.data["ssh_port"].clone();
    lab.c.save(d1, None).unwrap();
    let mut d2 = lab.c.draft("windows", "two").unwrap();
    assert_ne!(port, d2.data["ssh_port"]);
    d2.data["qmp_port"] = d2.data["ssh_port"].clone();
    assert!(lab.c.save(d2, None).is_err());
}

#[test]
fn edit_rejects_stale_versions_and_retained_leases() {
    let lab = Lab::new();
    let id = lab
        .c
        .save(lab.c.draft("ubuntu", "vm").unwrap(), None)
        .unwrap();
    let original = lab.c.document(&id).unwrap();
    let mut changed = original.clone();
    changed.data["cpus"] = json!(8);
    lab.c.save(changed, Some(&id)).unwrap();
    assert!(lab.c.save(original, Some(&id)).is_err());
    let fresh = lab.c.document(&id).unwrap();
    assert_eq!(fresh.data["cpus"], 8);
    fs::create_dir_all(lab.c.root.join("machines/vm/test-environment.lock")).unwrap();
    assert!(lab.c.save(fresh, Some(&id)).is_err());
    assert!(lab.ok(&["status", "vm"])["busy"].as_bool().unwrap());
}

#[test]
fn old_registration_is_readonly_until_matching_import() {
    let lab = Lab::new();
    lab.write("in.json", &ubuntu());
    let doc = Document::load(&lab.dir.path().join("in.json")).unwrap();
    let id = lab.c.preview(doc.clone(), None).unwrap().id;
    let metadata = json!({"id":id,"name":"alpha","os":"ubuntu","state_dir":doc.data["state_dir"],
        "ssh_port":2288,"memory":4096,"cpus":4,"graphical":false});
    fs::create_dir_all(&lab.c.registry).unwrap();
    lab.write(&format!("reg/{id}.json"), &metadata);
    let before = lab.ok(&["status", "alpha"]);
    assert_eq!(before["managed"], false);
    assert!(!lab.run(&["start", "alpha"]).status.success());
    let mut wrong = doc.clone();
    wrong.data["graphical"] = json!(true);
    wrong.data["qmp_port"] = json!(2290);
    assert!(lab.c.save(wrong, None).is_err());
    assert_eq!(lab.c.save(doc, None).unwrap(), id);
    let list = lab.ok(&["list", "--json"]);
    assert_eq!(list["machines"].as_array().unwrap().len(), 1);
    assert_eq!(list["machines"][0]["managed"], true);
}

#[test]
fn broken_profile_does_not_hide_healthy_siblings() {
    let lab = Lab::new();
    lab.ok(&["create", "--preset", "disk", "--name", "one", "--json"]);
    fs::write(lab.c.root.join("profiles/bad.json"), "{").unwrap();
    let list = lab.ok(&["list", "--json"]);
    assert_eq!(list["machines"][0]["name"], "one");
    assert_eq!(list["warnings"].as_array().unwrap().len(), 1);
}

#[test]
#[ignore = "requires QEMU, runs on a fresh temporary overlay with TCG"]
fn native_disk_screen_and_launch_fence() {
    let lab = Lab::new();
    let source = lab.dir.path().join("base.raw");
    fs::File::create(&source)
        .unwrap()
        .set_len(4 * 1024 * 1024)
        .unwrap();
    lab.ok(&[
        "create", "--preset", "disk", "--name", "vm", "--cpus", "1", "--memory", "512", "--image",
        "base.raw", "--format", "raw", "--json",
    ]);
    let started = lab.ok(&["start", "vm", "--json"]);
    let launch = started["machine"]["launch"].as_str().unwrap();
    struct Shutdown<'a>(&'a Lab, &'a str);
    impl Drop for Shutdown<'_> {
        fn drop(&mut self) {
            let _ = self
                .0
                .run(&["stop", "vm", "--force", "--if-launch", self.1]);
        }
    }
    let cleanup = Shutdown(&lab, launch);
    assert!(
        !lab.run(&["stop", "vm", "--force", "--if-launch", "other"])
            .status
            .success()
    );
    assert_eq!(lab.ok(&["status", "vm"])["state"], "running");
    assert!(!lab.run(&["start", "vm"]).status.success());
    let png = lab.run(&["screenshot", "vm", "-o", "-"]);
    assert!(
        png.status.success(),
        "{}",
        String::from_utf8_lossy(&png.stderr)
    );
    assert!(png.stdout.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert!(
        lab.run(&["stop", "vm", "--if-launch", launch])
            .status
            .success()
    );
    assert_eq!(lab.ok(&["status", "vm"])["state"], "stopping");
    drop(cleanup);
    assert_eq!(lab.ok(&["status", "vm"])["state"], "stopped");
    assert!(fs::read(source).unwrap().iter().all(|b| *b == 0));
}
