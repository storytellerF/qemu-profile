//! Explicit legacy actions. No query or capture depends on the script bridge.
use crate::{Catalog, bash, command, python, runtime_dir};
use anyhow::Result;
use std::process::Command;

pub(crate) fn script(c: &Catalog, name: &str) -> Result<Command> {
    let mut cmd = command(python());
    cmd.args(["-B", "-X", "utf8"])
        .arg(runtime_dir()?.join("scripts").join(name));
    configure(c, &mut cmd);
    Ok(cmd)
}

pub(crate) fn configure(c: &Catalog, cmd: &mut Command) {
    #[cfg(windows)]
    if let Some(dir) = bash().parent() {
        let git = dir.join("../usr/bin");
        let utils = if git.join("dirname.exe").exists() {
            git
        } else {
            dir.to_owned()
        };
        let mut paths = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .collect::<Vec<_>>();
        if utils.join("dirname.exe").exists() && !paths.contains(&utils) {
            paths.push(utils);
            if let Ok(path) = std::env::join_paths(paths) {
                cmd.env("PATH", path);
            }
        }
    }
    if let Some(py) = std::env::var_os("QEMU_PROFILE_PYTHON") {
        cmd.env("QEMU_STATE_PYTHON", py);
    }
    cmd.env("QEMU_GUESTS_REGISTRY_DIR", &c.registry)
        .env("QEMU_ALPINE_BASE_DIR", &c.alpine)
        .env("QEMU_BASH_BINARY", bash())
        .env("PYTHONDONTWRITEBYTECODE", "1");
}
