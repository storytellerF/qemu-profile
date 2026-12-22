//! Private control channel for local QEMU instances. Verify the peer on the
//! connected stream before sending a command, including read-only captures.
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use socket2::{Domain, SockAddr, Socket, Type};
use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    time::{Duration, Instant},
};

#[cfg(windows)]
fn peer_pid(socket: &Socket) -> Result<u32> {
    use std::{os::windows::io::AsRawSocket, ptr};
    use windows_sys::Win32::Networking::WinSock::{WSAGetLastError, WSAIoctl};
    let (mut pid, mut bytes) = (0u32, 0u32);
    // SAFETY: SIO_AF_UNIX_GETPEERPID (afunix.h) writes one ULONG. The socket
    // stays live and both outputs are valid for this synchronous ioctl.
    unsafe {
        if WSAIoctl(
            socket.as_raw_socket() as usize,
            0x58000100,
            ptr::null(),
            0,
            (&raw mut pid).cast(),
            4,
            &mut bytes,
            ptr::null_mut(),
            None,
        ) != 0
        {
            return Err(std::io::Error::from_raw_os_error(WSAGetLastError()).into());
        }
    }
    // Winsock may leave bytesReturned at zero on success. The kernel PID must also match the launch record below.
    ensure!(pid > 0, "Invalid peer identity");
    Ok(pid)
}

#[cfg(target_os = "linux")]
fn peer_pid(socket: &Socket) -> Result<u32> {
    use std::os::fd::AsRawFd;
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut size = std::mem::size_of_val(&cred) as libc::socklen_t;
    // SAFETY: the borrowed descriptor remains open and the buffer is sized for ucred.
    let rc = unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut cred).cast(),
            &mut size,
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    ensure!(cred.pid > 0, "Invalid peer identity");
    Ok(cred.pid as u32)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn peer_pid(_: &Socket) -> Result<u32> {
    bail!("Unsupported host for local peer verification")
}

pub struct Qmp {
    socket: BufReader<Socket>,
    deadline: Instant,
    sequence: u64,
}

fn frame<R: BufRead>(reader: &mut R, mut budget: impl FnMut(&R) -> Result<()>) -> Result<Value> {
    let mut bytes = vec![];
    loop {
        budget(reader)?;
        let buf = reader.fill_buf()?;
        ensure!(!buf.is_empty(), "QMP disconnected");
        let end = buf.iter().position(|b| *b == b'\n');
        let count = end.map_or(buf.len(), |i| i + 1);
        ensure!(bytes.len() + count <= 1024 * 1024, "QMP frame too large");
        bytes.extend_from_slice(&buf[..count]);
        reader.consume(count);
        if end.is_some() {
            return Ok(serde_json::from_slice(&bytes)?);
        }
    }
}

// QEMU admits one client per monitor and has a small accept queue. Retry
// only queue admission, before any identity check or byte of QMP traffic.
#[cfg(target_os = "linux")]
fn enqueue(socket: &Socket, address: &SockAddr) -> std::io::Result<bool> {
    // AF_UNIX returns EAGAIN on a full queue. There is no pending TCP-style
    // connection to poll in that case (poll would report POLLHUP).
    socket.set_nonblocking(true)?;
    match socket.connect(address) {
        Ok(()) => {
            socket.set_nonblocking(false)?;
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(false),
        Err(e) => Err(e),
    }
}

#[cfg(windows)]
fn enqueue(socket: &Socket, address: &SockAddr) -> std::io::Result<bool> {
    use windows_sys::Win32::Networking::WinSock::WSAENOBUFS;
    match socket.connect_timeout(address, Duration::from_millis(600)) {
        Ok(()) => Ok(true),
        Err(e) if e.raw_os_error() == Some(WSAENOBUFS) => Ok(false),
        Err(e) => Err(e),
    }
}

fn connect(path: &Path, pid: u32) -> Result<Socket> {
    let address = SockAddr::unix(path)?;
    let deadline = Instant::now() + Duration::from_secs(3);
    let socket = loop {
        let socket = Socket::new(Domain::UNIX, Type::STREAM, None)?;
        if enqueue(&socket, &address).context("Cannot connect to private QMP endpoint")? {
            break socket;
        }
        drop(socket);
        ensure!(
            Instant::now() < deadline,
            "Private QMP connection queue still busy"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    ensure!(peer_pid(&socket)? == pid, "QMP peer has changed");
    Ok(socket)
}

#[derive(Debug)]
struct ResponseTimeout;
impl std::fmt::Display for ResponseTimeout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("QMP response timed out")
    }
}
impl std::error::Error for ResponseTimeout {}

// Preserve the verified peer across a timed-out handshake. Reconnecting
// would both lose the peer and consume another slot in a stalled listen queue.
#[derive(Debug)]
struct SilentPeer(Socket);
impl std::fmt::Display for SilentPeer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("QMP handshake timed out")
    }
}
impl std::error::Error for SilentPeer {}

/// A force request may encounter a wedged event loop. An identity, protocol
/// or UUID failure never permits the signal path. Only a read timeout can.
pub enum Power {
    Acpi(Qmp),
    Quit(Qmp),
    Unresponsive(Socket),
}
impl Power {
    pub fn prepare(force: bool, monitor: Result<Qmp>) -> Result<Self> {
        match monitor {
            Ok(q) if force => Ok(Self::Quit(q)),
            Ok(q) => Ok(Self::Acpi(q)),
            Err(e) if force && e.is::<SilentPeer>() => {
                Ok(Self::Unresponsive(e.downcast::<SilentPeer>()?.0))
            }
            Err(e) => Err(e),
        }
    }
    pub fn dispatch(mut self, pid: u32, verify: impl Fn() -> Result<()>) -> Result<()> {
        verify()?;
        match &mut self {
            Self::Acpi(q) => {
                q.execute("system_powerdown", json!({}))?;
            }
            Self::Quit(q) => match q.execute("quit", json!({})) {
                Ok(_) => (),
                Err(e) if e.is::<ResponseTimeout>() => crate::platform::terminate(pid, verify)?,
                Err(e) => return Err(e),
            },
            Self::Unresponsive(peer) => {
                ensure!(peer_pid(peer)? == pid, "Disconnected QMP peer");
                crate::platform::terminate(pid, verify)?;
            }
        }
        Ok(())
    }
}

impl Qmp {
    pub fn verified(
        path: &Path,
        pid: u32,
        verify: impl FnOnce() -> Result<()>,
        uuid: Option<&str>,
        verify_launch: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<Self> {
        let socket = connect(path, pid)?;
        verify()?;
        socket.set_write_timeout(Some(Duration::from_secs(1)))?;
        let mut qmp = Self {
            socket: BufReader::new(socket),
            sequence: 0,
            deadline: Instant::now() + Duration::from_secs(3),
        };
        match qmp.handshake(uuid).and_then(|()| verify_launch(&mut qmp)) {
            Ok(()) => Ok(qmp),
            Err(e) if e.is::<ResponseTimeout>() => Err(SilentPeer(qmp.socket.into_inner()).into()),
            Err(e) => Err(e),
        }
    }

    fn handshake(&mut self, uuid: Option<&str>) -> Result<()> {
        ensure!(self.read()?.get("QMP").is_some(), "Invalid QMP greeting");
        self.execute("qmp_capabilities", json!({}))?;
        let id = self.execute("query-uuid", json!({}))?;
        let actual = uuid::Uuid::parse_str(id["UUID"].as_str().context("Missing QMP UUID")?)?;
        if let Some(expected) = uuid {
            ensure!(
                uuid::Uuid::parse_str(expected)? == actual,
                "Different VM UUID"
            );
        }
        Ok(())
    }

    fn read(&mut self) -> Result<Value> {
        let deadline = self.deadline;
        frame(&mut self.socket, |reader| {
            let time = deadline
                .checked_duration_since(Instant::now())
                .ok_or(ResponseTimeout)?;
            reader.get_ref().set_read_timeout(Some(time))?;
            Ok(())
        })
        .map_err(|err| {
            if err.downcast_ref::<std::io::Error>().is_some_and(|e| {
                matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                )
            }) {
                err.context(ResponseTimeout)
            } else {
                err
            }
        })
    }

    pub fn execute(&mut self, name: &str, args: Value) -> Result<Value> {
        self.sequence += 1;
        let request = json!({"execute":name,"arguments":args,"id":self.sequence});
        writeln!(self.socket.get_mut(), "{request}\r")?;
        loop {
            if let Some(result) = reply(self.read()?, self.sequence, name)? {
                return Ok(result);
            }
        }
    }
}

fn reply(mut value: Value, id: u64, name: &str) -> Result<Option<Value>> {
    if value["event"].is_string() {
        return Ok(None);
    }
    ensure!(
        value["id"].as_u64() == Some(id),
        "Mismatched QMP reply to {name}"
    );
    if value.get("error").is_some() {
        bail!("QMP command {name} was rejected")
    }
    Ok(Some(
        value
            .get_mut("return")
            .map(Value::take)
            .context("Incomplete QMP reply")?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    #[test]
    fn full_local_queue_waits_for_admission_and_still_verifies_peer() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("s");
        let address = SockAddr::unix(&path).unwrap();
        let listener = Socket::new(Domain::UNIX, Type::STREAM, None).unwrap();
        listener.bind(&address).unwrap();
        listener.listen(0).unwrap();
        let pid = std::process::id();
        let _first = connect(&path, pid).unwrap();
        let full = Socket::new(Domain::UNIX, Type::STREAM, None).unwrap();
        assert!(!enqueue(&full, &address).unwrap());
        let receiver = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            listener.accept().unwrap();
            listener
        });
        let _second = connect(&path, pid).unwrap();
        let listener = receiver.join().unwrap();
        listener.accept().unwrap();
        assert!(connect(&path, pid + 1).is_err());
    }

    #[test]
    fn events_do_not_satisfy_pending_requests() {
        assert!(reply(json!({"event":"STOP"}), 2, "quit").unwrap().is_none());
        assert!(reply(json!({"id":1,"return":true}), 2, "quit").is_err());
        assert!(reply(json!({"id":2,"error":{}}), 2, "quit").is_err());
        assert_eq!(
            reply(json!({"id":2,"return":{}}), 2, "quit").unwrap(),
            Some(json!({}))
        );
    }
    #[test]
    fn split_and_adjacent_frames() {
        let mut input = BufReader::with_capacity(
            3,
            b"{\"event\":\"STOP\"}\r\n{\"return\":true}\r\n".as_slice(),
        );
        assert_eq!(frame(&mut input, |_| Ok(())).unwrap()["event"], "STOP");
        assert_eq!(frame(&mut input, |_| Ok(())).unwrap()["return"], true);
    }
    #[test]
    fn rejects_truncated_or_oversized_frames() {
        assert!(frame(&mut &b"{}"[..], |_| Ok(())).is_err());
        assert!(frame(&mut vec![b'a'; 1024 * 1024 + 1].as_slice(), |_| Ok(())).is_err());
    }
}
