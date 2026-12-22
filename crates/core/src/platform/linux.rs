use super::FileInfo;
use anyhow::{Context, Result};
use std::{
    collections::HashSet,
    fs,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::Path,
};

pub fn listeners(pid: u32) -> Result<HashSet<u16>> {
    let mut sockets = HashSet::new();
    for item in fs::read_dir(format!("/proc/{pid}/fd"))? {
        let link = match fs::read_link(item?.path()) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            other => other?,
        };
        if let Some(s) = link
            .to_str()
            .and_then(|s| s.strip_prefix("socket:["))
            .and_then(|s| s.strip_suffix(']'))
        {
            sockets.insert(s.to_owned());
        }
    }
    let mut ports = HashSet::new();
    for row in fs::read_to_string("/proc/net/tcp")?.lines().skip(1) {
        let parts: Vec<_> = row.split_whitespace().collect();
        if parts.get(3) == Some(&"0A")
            && sockets.contains(*parts.get(9).context("Missing listener inode")?)
            && let Some(port) = parts[1].strip_prefix("0100007F:")
        {
            ports.insert(u16::from_str_radix(port, 16)?);
        }
    }
    Ok(ports)
}

pub fn file_info(path: &Path) -> Result<FileInfo> {
    let m = super::plain(path)?;
    let ns = m
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos()
        .try_into()?;
    Ok(FileInfo {
        fingerprint: [m.dev(), m.ino(), m.len(), ns],
        links: m.nlink(),
    })
}
pub fn private_new(path: &Path) -> Result<()> {
    Ok(fs::DirBuilder::new().mode(0o700).create(path)?)
}

/// A competing launcher may already have created an empty lock directory.
/// A plain rename would silently replace it.
pub fn move_new(from: &Path, to: &Path) -> Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let source = CString::new(from.as_os_str().as_bytes())?;
    let dest = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: both terminated path strings live across this one syscall.
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            source.as_ptr(),
            libc::AT_FDCWD,
            dest.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

/// Pin the process before the last launch/scope check. Never signal by number.
pub fn terminate(pid: u32, verify: impl FnOnce() -> Result<()>) -> Result<()> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    let pid = i32::try_from(pid)?;
    // SAFETY: pidfd_open returns a fresh descriptor on success.
    let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if raw < 0 {
        return Err(std::io::Error::last_os_error()).context("Cannot open pidfd");
    }
    // SAFETY: this function owns the successful pidfd_open result.
    let fd = unsafe { OwnedFd::from_raw_fd(raw as i32) };
    verify()?;
    // SAFETY: the fd is live. Null siginfo and zero flags request a normal signal.
    let sent = unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            fd.as_raw_fd(),
            libc::SIGKILL,
            std::ptr::null::<libc::siginfo_t>(),
            0,
        )
    };
    if sent < 0 {
        return Err(std::io::Error::last_os_error()).context("Cannot signal verified guest");
    }
    Ok(())
}
