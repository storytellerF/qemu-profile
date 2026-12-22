//! Local VM catalog. File locks serialize writers across CLI and desktop processes.
//! A profile is data. Only an explicit lifecycle command may execute a runtime.
mod alpine;
mod catalog;
mod clone;
pub use clone::CloneMode;
mod compat;
mod endpoint;
mod failure;
pub use failure::Failure;
mod hardware;
mod installation;
mod lease;
mod plan;
pub use plan::{Kind, Plan};
mod lifecycle;
mod machine;
mod native;
mod recovery;
mod registry;
pub use lease::OwnerState;
pub use machine::Occupancy;
mod platform;
mod profile;
mod qmp;
mod services;
mod storage;
mod work;
pub use services::Service;

pub use catalog::{Catalog, Dashboard, Live, Machine, Phase};
pub use lifecycle::{Action, Request};
pub use profile::{AlpineNetwork, Document, Engine, PRESETS, Preset, checksum};

use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Command,
};

pub(crate) fn read_text(path: &Path) -> Result<String> {
    let mut data = String::new();
    let file = File::open(path).with_context(|| format!("Cannot open {}", path.display()))?;
    ensure!(file.metadata()?.is_file(), "Expected a regular file");
    file.take(1024 * 1024 + 1).read_to_string(&mut data)?;
    ensure!(data.len() <= 1024 * 1024, "Configuration exceeds 1 MiB");
    Ok(data.trim_start_matches('\u{feff}').to_owned())
}

fn private_dir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)?;
    ensure!(
        path.symlink_metadata()?.is_dir(),
        "Expected a local directory"
    );
    Ok(())
}

fn publish(path: &Path, bytes: &[u8], replace: bool) -> Result<()> {
    let parent = path.parent().context("Missing directory")?;
    private_dir(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    if replace {
        file.persist(path)?;
    } else {
        file.persist_noclobber(path)?;
    }
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    Ok(())
}

struct FileLock(File);

impl Drop for FileLock {
    fn drop(&mut self) {
        // On Linux flock follows the open file description. An unrelated
        // concurrent fork can retain a copy until exec, even with CLOEXEC.
        // End exclusion here. Closing the file still covers process exit.
        let _ = self.0.unlock();
    }
}

fn lock(path: &Path) -> Result<FileLock> {
    let mut options = File::options();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && !platform::redirected(&meta),
        "Invalid guard file"
    );
    file.try_lock()
        .context("Operation in progress. Try again after it finishes")?;
    Ok(FileLock(file))
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn lock_lifetime_ends_before_concurrent_process_exec() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("gate");
    let held = lock(&path).unwrap();
    // A concurrent fork has the same open file description until exec.
    let inherited = held.0.try_clone().unwrap();
    assert!(lock(&path).is_err());
    drop(held);
    let next = lock(&path).unwrap();
    drop(inherited);
    assert!(lock(&path).is_err());
    drop(next);
    assert!(lock(&path).is_ok());
}

fn command(executable: impl AsRef<std::ffi::OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(executable);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    cmd
}

fn user_home() -> Result<PathBuf> {
    std::env::home_dir().context("User home unavailable")
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Host {
    pub platform: &'static str,
    pub cpus: usize,
    pub total_memory: u64,
    pub used_memory: u64,
    pub qemu: bool,
    pub image_tool: bool,
    pub python: bool,
    pub bash: bool,
    pub runtime: bool,
    pub compatibility_for: [&'static str; 4],
    pub accelerators: Vec<String>,
    pub home: PathBuf,
}

pub fn runtime_dir() -> Result<PathBuf> {
    let executable = std::env::current_exe()?;
    let bin = executable
        .parent()
        .context("Missing installation directory")?;
    let mut roots = vec![bin.join("runtime"), bin.join("../lib/qemu-profile/runtime")];
    if let Some(dir) = std::env::var_os("QEMU_PROFILE_RUNTIME") {
        roots = vec![dir.into()];
    } else if bin.parent().is_some_and(|p| p.ends_with("target")) {
        roots.push(bin.join("../../runtime"));
    }
    roots.into_iter().find(|root| root.join("scripts/guest-vm.py").is_file())
        .context("Compatibility runtime not found. Install runtime beside the binary or set QEMU_PROFILE_RUNTIME")
}

pub fn python() -> std::ffi::OsString {
    std::env::var_os("QEMU_PROFILE_PYTHON")
        .unwrap_or_else(|| if cfg!(windows) { "python" } else { "python3" }.into())
}

pub fn bash() -> PathBuf {
    if let Some(path) = std::env::var_os("QEMU_BASH_BINARY") {
        return path.into();
    }
    #[cfg(windows)]
    for dir in ["LOCALAPPDATA", "ProgramFiles"] {
        if let Some(base) = std::env::var_os(dir) {
            let path = PathBuf::from(base).join(if dir == "LOCALAPPDATA" {
                "Programs/Git/bin/bash.exe"
            } else {
                "Git/bin/bash.exe"
            });
            if path.is_file() {
                return path;
            }
        }
    }
    "bash".into()
}

fn installed(name: impl AsRef<std::ffi::OsStr>) -> bool {
    let path = Path::new(&name);
    let matches = |p: &Path| {
        p.is_file()
            || (cfg!(windows) && p.extension().is_none() && p.with_extension("exe").is_file())
    };
    if path.components().count() > 1 {
        return matches(path);
    }
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .any(|p| matches(&p.join(path)))
}

impl Catalog {
    pub fn doctor(&self) -> Host {
        let mut system = sysinfo::System::new();
        system.refresh_memory();
        let available = |mut cmd: Command| {
            cmd.arg("--version")
                .output()
                .is_ok_and(|o| o.status.success())
        };
        let result = command("qemu-system-x86_64")
            .args(["-accel", "help"])
            .output();
        let accelerators = result
            .as_ref()
            .ok()
            .map(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .map(str::trim)
                    .filter(|s| matches!(*s, "whpx" | "kvm" | "tcg" | "hvf"))
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        Host {
            platform: std::env::consts::OS,
            cpus: std::thread::available_parallelism().map_or(1, usize::from),
            total_memory: system.total_memory(),
            used_memory: system.used_memory(),
            qemu: result.is_ok_and(|o| o.status.success()),
            accelerators,
            image_tool: available(command("qemu-img")),
            python: installed(python()),
            bash: installed(bash()),
            compatibility_for: [
                "install/resume",
                "Alpine Docker",
                "macOS / VirGL / custom",
                "MCP / guest",
            ],
            runtime: runtime_dir().is_ok(),
            home: self.root.clone(),
        }
    }
}
