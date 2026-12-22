//! Process identity, listener ownership and launch isolation on supported hosts.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path, process::Command};

#[cfg(windows)]
mod win;
#[cfg(windows)]
pub use win::{file_info, listeners, move_new, private_new, terminate};
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{file_info, listeners, move_new, private_new, terminate};

#[cfg(test)]
#[test]
fn directory_commit_never_replaces_a_competing_empty_destination() {
    let root = tempfile::tempdir().unwrap();
    let staged = root.path().join("staged");
    let dest = root.path().join("competing");
    private_new(&staged).unwrap();
    private_new(&dest).unwrap();
    fs::write(staged.join("owner"), b"ours").unwrap();
    assert!(move_new(&staged, &dest).is_err());
    assert!(staged.join("owner").exists());
    assert!(dest.read_dir().unwrap().next().is_none());
    fs::remove_dir(&dest).unwrap();
    move_new(&staged, &dest).unwrap();
    assert!(dest.join("owner").exists());
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity(String, #[cfg(windows)] u64, #[cfg(unix)] String);

impl Identity {
    pub fn validate(&self) -> Result<u64> {
        ensure!(Path::new(&self.0).is_absolute(), "Invalid process image");
        #[cfg(windows)]
        let time = self.1;
        #[cfg(unix)]
        let time = {
            let time = self.1.parse::<u64>()?;
            ensure!(time.to_string() == self.1, "Invalid process time");
            time
        };
        ensure!(time > 0, "Invalid process creation time");
        Ok(time)
    }
    pub fn retired(&self, pid: u32) -> Result<bool> {
        ensure!(pid != 0, "Invalid PID");
        Ok(birth(pid)? != Some(self.validate()?))
    }
    pub fn verify(&self, pid: u32) -> Result<()> {
        ensure!(
            !self.retired(pid)? && identity(pid)? == *self,
            "Process identity changed"
        );
        Ok(())
    }
}

pub fn identity(pid: u32) -> Result<Identity> {
    ensure!(pid > 0, "Invalid PID");
    let time = birth(pid)?.context("Process exited")?;
    #[cfg(windows)]
    let result = Identity(win::image(pid)?, time);
    #[cfg(target_os = "linux")]
    let result = Identity(
        fs::read_link(format!("/proc/{pid}/exe"))?
            .into_os_string()
            .into_string()
            .map_err(|_| anyhow::anyhow!("Invalid executable path"))?,
        time.to_string(),
    );
    ensure!(
        birth(pid)? == Some(time),
        "Process changed during inspection"
    );
    Ok(result)
}

#[cfg(windows)]
pub fn birth(pid: u32) -> Result<Option<u64>> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::{ERROR_INVALID_PARAMETER, FILETIME, WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::Threading::{
            GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
            WaitForSingleObject,
        },
    };
    // SAFETY: OpenProcess returns an owned handle or null. The handle stays
    // live through both calls, with distinct writable FILETIME outputs.
    unsafe {
        let raw = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            pid,
        );
        if raw.is_null() {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
                return Ok(None);
            }
            return Err(err.into());
        }
        let handle = OwnedHandle::from_raw_handle(raw);
        match WaitForSingleObject(handle.as_raw_handle(), 0) {
            WAIT_OBJECT_0 => return Ok(None),
            WAIT_TIMEOUT => {}
            _ => return Err(std::io::Error::last_os_error().into()),
        }
        let mut start = FILETIME::default();
        if GetProcessTimes(
            handle.as_raw_handle(),
            &mut start,
            &mut FILETIME::default(),
            &mut FILETIME::default(),
            &mut FILETIME::default(),
        ) == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(Some(
            (u64::from(start.dwHighDateTime) << 32) | u64::from(start.dwLowDateTime),
        ))
    }
}

#[cfg(target_os = "linux")]
pub fn birth(pid: u32) -> Result<Option<u64>> {
    let text = match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        value => value?,
    };
    let fields = text
        .rsplit_once(')')
        .context("Invalid process stat")?
        .1
        .split_whitespace()
        .collect::<Vec<_>>();
    if fields.first() == Some(&"Z") {
        return Ok(None);
    }
    Ok(Some(
        fields.get(19).context("Missing process start")?.parse()?,
    ))
}

pub fn detach(cmd: &mut Command) -> Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::Foundation::{
            HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation,
        };
        // A supervisor may have launched the CLI with inheritable pipes.
        // Redirecting the child stdio alone leaves those other handles open
        // in QEMU and prevents the supervisor from observing EOF.
        for raw in [
            std::io::stdin().as_raw_handle(),
            std::io::stdout().as_raw_handle(),
            std::io::stderr().as_raw_handle(),
        ] {
            if raw.is_null() || raw == INVALID_HANDLE_VALUE {
                continue;
            }
            // SAFETY: the streams retain ownership. Only the inheritance flag changes.
            unsafe {
                SetHandleInformation(raw, HANDLE_FLAG_INHERIT, 0);
            }
        }
        cmd.creation_flags(0x00000008 | 0x00000200 | win::job_flags()?); // detached, own process group
    }

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: setsid is async-signal-safe and touches only the child.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
    }
    Ok(())
}

pub fn plain(path: &Path) -> Result<fs::Metadata> {
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_file() && !redirected(&meta),
        "Expected a regular local file"
    );
    Ok(meta)
}

pub fn redirected(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(unix)]
    {
        meta.is_symlink()
    }
}

pub struct FileInfo {
    pub fingerprint: [u64; 4],
    pub links: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pid_alone_is_not_identity() {
        let pid = std::process::id();
        let mut id = identity(pid).unwrap();
        id.verify(pid).unwrap();
        id.0.push_str(".different");
        assert!(!id.retired(pid).unwrap());
        assert!(id.verify(pid).is_err());
        assert!(id.retired(0).is_err());
    }
    #[test]
    fn own_listener_only() {
        let sock = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        assert!(
            listeners(std::process::id())
                .unwrap()
                .contains(&sock.local_addr().unwrap().port())
        );
    }
}
