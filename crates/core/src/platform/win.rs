use super::FileInfo;
use anyhow::{Result, bail, ensure};
use std::{
    collections::HashSet,
    fs::File,
    io,
    os::windows::{
        ffi::OsStrExt,
        fs::MetadataExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr,
};
use windows_sys::Win32::{
    Foundation::{ERROR_INSUFFICIENT_BUFFER, LocalFree},
    NetworkManagement::IpHelper::{GetExtendedTcpTable, TCP_TABLE_OWNER_PID_LISTENER},
    Security::{
        Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
        SECURITY_ATTRIBUTES,
    },
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateDirectoryW, GetFileInformationByHandle,
        MOVEFILE_WRITE_THROUGH, MoveFileExW,
    },
    System::{JobObjects::*, Threading::*},
};

pub fn image(pid: u32) -> Result<String> {
    let mut wide = vec![0u16; 32768];
    let mut len = wide.len() as u32;
    // SAFETY: the query borrows the owned process handle and a buffer of len WCHARs.
    unsafe {
        let raw = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if raw.is_null() {
            return Err(io::Error::last_os_error().into());
        }
        let handle = OwnedHandle::from_raw_handle(raw);
        if QueryFullProcessImageNameW(handle.as_raw_handle(), 0, wide.as_mut_ptr(), &mut len) == 0 {
            return Err(io::Error::last_os_error().into());
        }
    }
    Ok(String::from_utf16(&wide[..len as usize])?.to_lowercase())
}

pub fn job_flags() -> Result<u32> {
    let mut member = 0;
    let mut limits = JOBOBJECT_BASIC_LIMIT_INFORMATION::default();
    // SAFETY: pseudo handle is borrowed. The null job denotes this process's job.
    unsafe {
        if IsProcessInJob(GetCurrentProcess(), ptr::null_mut(), &mut member) == 0 {
            return Err(io::Error::last_os_error().into());
        }
        if member == 0 {
            return Ok(0);
        }
        if QueryInformationJobObject(
            ptr::null_mut(),
            JobObjectBasicLimitInformation,
            (&raw mut limits).cast(),
            size_of_val(&limits) as u32,
            ptr::null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error().into());
        }
    }
    // A CI runner can deliberately own a group of disposable VMs. In that
    // case remain in the job, so the runner can enforce its own lifetime.
    if std::env::var("QEMU_PROFILE_JOB_LIFETIME").as_deref() == Ok("inherit") {
        return Ok(0);
    }
    let flags = limits.LimitFlags;
    if flags & JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE == 0
        || flags & JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK != 0
    {
        return Ok(0);
    }
    ensure!(
        flags & JOB_OBJECT_LIMIT_BREAKAWAY_OK != 0,
        "Windows job would kill this VM on exit. Launch from an independent terminal"
    );
    Ok(CREATE_BREAKAWAY_FROM_JOB)
}

pub fn listeners(pid: u32) -> Result<HashSet<u16>> {
    let mut bytes = 65536u32;
    for _ in 0..4 {
        // MIB_TCPTABLE_OWNER_PID is a count followed by rows of six DWORDs.
        ensure!(bytes <= 16 * 1024 * 1024, "TCP listener table too large");
        let mut words = vec![0u32; (bytes as usize).div_ceil(4)];
        // SAFETY: aligned storage covers the entire requested byte count.
        let result = unsafe {
            GetExtendedTcpTable(
                words.as_mut_ptr().cast(),
                &mut bytes,
                0,
                2,
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        if result == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        if result != 0 {
            return Err(io::Error::from_raw_os_error(result as i32).into());
        }
        let count = words[0] as usize;
        ensure!(count <= (words.len() - 1) / 6, "Incomplete TCP table");
        return Ok(words[1..]
            .as_chunks::<6>()
            .0
            .iter()
            .take(count)
            .filter(|r| r[5] == pid && r[1].to_ne_bytes() == [127, 0, 0, 1])
            .map(|r| u16::from_be(r[2] as u16))
            .collect());
    }
    bail!("TCP table changed repeatedly")
}

pub fn file_info(path: &Path) -> Result<FileInfo> {
    super::plain(path)?;
    let file = File::open(path)?;
    let meta = file.metadata()?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: info is a full writable output structure and file remains open.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
    };
    let mut id = FILE_ID_INFO::default();
    // CPython 3.12 uses FILE_ID_INFO, including the full 64-bit volume serial.
    // SAFETY: file remains open and id is a full output buffer.
    let (volume, inode) = if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&raw mut id).cast(),
            size_of_val(&id) as u32,
        )
    } != 0
    {
        (
            id.VolumeSerialNumber,
            u64::try_from(u128::from_le_bytes(id.FileId.Identifier))?,
        )
    } else {
        (
            u64::from(info.dwVolumeSerialNumber),
            (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        )
    };
    let ns = meta
        .last_write_time()
        .checked_sub(116444736000000000)
        .and_then(|x| x.checked_mul(100))
        .ok_or_else(|| anyhow::anyhow!("Invalid disk timestamp"))?;
    Ok(FileInfo {
        fingerprint: [volume, inode, meta.len(), ns],
        links: info.nNumberOfLinks.into(),
    })
}

/// Create a fresh directory with protected, inheritable owner/SYSTEM/admin access.
pub fn private_new(path: &Path) -> Result<()> {
    let sddl: Vec<u16> = "D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)\0"
        .encode_utf16()
        .collect();
    let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut descriptor = ptr::null_mut();
    // SAFETY: strings are terminated, the allocated descriptor remains valid until
    // CreateDirectoryW returns and is released exactly once with LocalFree.
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            ptr::null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error().into());
        }
        let attr = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let failed = (CreateDirectoryW(name.as_ptr(), &attr) == 0).then(io::Error::last_os_error);
        LocalFree(descriptor);
        if let Some(err) = failed {
            return Err(err.into());
        }
    }
    Ok(())
}

/// An exclusive move. Never request MOVEFILE_REPLACE_EXISTING.
pub fn move_new(from: &Path, to: &Path) -> Result<()> {
    let wide = |p: &Path| -> Result<Vec<u16>> {
        let name = p.as_os_str().encode_wide().collect::<Vec<_>>();
        ensure!(!name.contains(&0), "Invalid move path");
        Ok(name.into_iter().chain([0]).collect())
    };
    let source = wide(from)?;
    let dest = wide(to)?;
    // SAFETY: source and dest are valid NUL-terminated UTF-16 strings.
    if unsafe { MoveFileExW(source.as_ptr(), dest.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

/// Hold the process object across the final identity check and dispatch.
pub fn terminate(pid: u32, verify: impl FnOnce() -> Result<()>) -> Result<()> {
    // SAFETY: OpenProcess returns an owned handle or null. Keeping that handle
    // open prevents reuse of the process ID until after the checked dispatch.
    let raw = unsafe {
        OpenProcess(
            PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            pid,
        )
    };
    if raw.is_null() {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: raw is a valid, uniquely owned process handle.
    let process = unsafe { OwnedHandle::from_raw_handle(raw) };
    verify()?;
    // SAFETY: only the kernel object we just verified receives this request.
    if unsafe { TerminateProcess(process.as_raw_handle(), 1) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}
