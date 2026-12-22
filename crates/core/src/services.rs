//! Read-only observations do not run acceptance commands or create credentials.
//! The authenticated check uses the guest's own SSH host pins and no global config.
use crate::{command, installation, lease, platform, profile::Profile};
use anyhow::{Context, Result, bail, ensure};
use http_body_util::{BodyExt, Empty, Limited};
use hyper::{Request, body::Bytes, client::conn::http1};
use hyper_util::rt::TokioIo;
use russh::{
    ChannelMsg, client,
    keys::{self, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    borrow::Cow,
    fs::File,
    io::Read,
    net::TcpStream,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    runtime::{Builder, Runtime},
    time::timeout,
};

const HOST: &str = "127.0.0.1";
const PROBE: Duration = Duration::from_millis(550);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Service {
    Disabled,
    Starting,
    Tcp,
    Protocol,
    Ready,
    Unhealthy,
    Unreachable,
    #[default]
    Unknown,
}

pub fn banner(port: u16) -> Service {
    let Ok(mut socket) = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), PROBE) else {
        return Service::Unreachable;
    };
    // A banner can span several TCP segments. Bound total wall time and bytes.
    let end = Instant::now() + PROBE;
    let mut data = [0; 255];
    let mut n = 0;
    while n < data.len() {
        let Some(left) = end.checked_duration_since(Instant::now()) else {
            return Service::Tcp;
        };
        if socket.set_read_timeout(Some(left)).is_err() {
            return Service::Unknown;
        }
        match socket.read(&mut data[n..]) {
            Ok(0) => return Service::Unhealthy,
            Ok(read) => n += read,
            Err(_) => return Service::Tcp,
        }
        if let Some(newline) = data[..n].iter().position(|b| *b == b'\n') {
            let line = &data[..newline];
            return if line
                .strip_prefix(b"SSH-2.0-")
                .or_else(|| line.strip_prefix(b"SSH-1.99-"))
                .is_some_and(|software| software.first().is_some_and(u8::is_ascii_graphic))
            {
                Service::Protocol
            } else {
                Service::Unhealthy
            };
        }
    }
    Service::Unhealthy
}

fn runtime() -> Result<Runtime> {
    Ok(Builder::new_current_thread().enable_all().build()?)
}

async fn http(
    stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    docker: bool,
) -> Result<()> {
    let (mut sender, conn) = http1::handshake(TokioIo::new(stream)).await?;
    let driver = tokio::spawn(conn);
    let result = async {
        let req = Request::get(if docker { "/_ping" } else { "/status" })
            .header("Host", "127.0.0.1")
            .header("Connection", "close")
            .body(Empty::<Bytes>::new())?;
        let response = sender.send_request(req).await?;
        ensure!(
            response.status().as_u16() == 200,
            "HTTP health request failed"
        );
        let body = Limited::new(response.into_body(), 65536)
            .collect()
            .await
            .map_err(|_| anyhow::anyhow!("Invalid HTTP response body"))?
            .to_bytes();
        if docker {
            ensure!(body.as_ref() == b"OK", "Docker did not answer _ping");
        } else {
            let status: Value = serde_json::from_slice(&body)?;
            ensure!(status["value"]["ready"] == true, "Appium is not ready");
        }
        Ok(())
    }
    .await;
    driver.abort();
    let _ = driver.await;
    result
}

pub fn endpoint(port: u16, docker: bool) -> Service {
    let Ok(rt) = runtime() else {
        return Service::Unknown;
    };
    rt.block_on(async {
        let Ok(Ok(socket)) = timeout(PROBE, tokio::net::TcpStream::connect((HOST, port))).await
        else {
            return Service::Unreachable;
        };
        match timeout(PROBE, http(socket, docker)).await {
            Ok(Ok(())) => Service::Ready,
            Ok(Err(_)) => Service::Unhealthy,
            Err(_) => Service::Tcp,
        }
    })
}

struct Peer {
    pins: Vec<PublicKey>,
    observed: Arc<OnceLock<PublicKey>>,
}
impl client::Handler for Peer {
    type Error = russh::Error;
    async fn check_server_key(
        &mut self,
        host: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = host else {
            return Ok(false);
        };
        let observed = self.observed.get_or_init(|| key.clone());
        Ok(observed == key
            && (self.pins.is_empty() || self.pins.iter().any(|k| k.key_data() == key.key_data())))
    }
}

pub fn custom(d: &Value) -> bool {
    d["acceptance"].as_array().is_some_and(|v| !v.is_empty())
}

pub struct Ssh {
    port: u16,
    user: String,
    key: Arc<keys::PrivateKey>,
    file: PathBuf,
    pins: Vec<PublicKey>,
    observed: Arc<OnceLock<PublicKey>>,
}

impl Ssh {
    pub fn open(p: &Profile, d: &Value, first: bool) -> Result<Self> {
        let file = p.home.join("known_hosts");
        let port = p.ssh.context("Missing SSH port")?;
        let pins = if lease::exists(&file)? {
            platform::plain(&file)?;
            let contents = crate::read_text(&file)?;
            ensure!(
                !contents.lines().any(|s| s.trim_start().starts_with('@')),
                "Unsupported SSH host key policy. Inspect known_hosts"
            );
            let keys = keys::known_hosts::known_host_keys_path(HOST, port, &file)?;
            ensure!(
                !keys.is_empty(),
                "Missing SSH host pin for configured port. Restore the port or verify the key"
            );
            keys.into_iter().map(|(_, key)| key).collect()
        } else {
            ensure!(first, "Missing pinned SSH host key for installed guest");
            vec![]
        };
        let key = keys::load_secret_key(d["access_key"].as_str().context("Missing SSH key")?, None)
            .map_err(|_| {
                anyhow::anyhow!("Cannot load SSH key. Check file format and permissions")
            })?;
        Ok(Self {
            port,
            user: installation::user(d)?.into(),
            key: Arc::new(key),
            file,
            pins,
            observed: Arc::new(OnceLock::new()),
        })
    }

    async fn connect(&self) -> Result<client::Handle<Peer>> {
        let mut config = client::Config {
            inactivity_timeout: Some(Duration::from_secs(15)),
            ..Default::default()
        };
        if !self.pins.is_empty() {
            let algs = config
                .preferred
                .key
                .iter()
                .filter(|algorithm| {
                    self.pins.iter().any(|key| {
                        key.algorithm() == **algorithm
                            || (key.algorithm().is_rsa() && (**algorithm).clone().is_rsa())
                    })
                })
                .cloned()
                .collect::<Vec<_>>();
            ensure!(!algs.is_empty(), "Unsupported SSH host key type");
            config.preferred.key = Cow::Owned(algs);
        }
        let peer = Peer {
            pins: self.pins.clone(),
            observed: self.observed.clone(),
        };
        let mut session = client::connect(Arc::new(config), (HOST, self.port), peer)
            .await
            .context("SSH handshake or host identity check failed")?;
        let key = PrivateKeyWithHashAlg::new(
            self.key.clone(),
            session.best_supported_rsa_hash().await?.flatten(),
        );
        ensure!(
            session
                .authenticate_publickey(&self.user, key)
                .await?
                .success(),
            "SSH authentication rejected"
        );
        Ok(session)
    }

    pub fn authenticated(&self, appium: bool, limit: Duration) -> Result<Service> {
        runtime()?.block_on(async {
            use tokio::time::{Instant, timeout_at};
            let deadline = Instant::now() + limit;
            let session = timeout_at(deadline, self.connect())
                .await
                .context("SSH authentication timed out")??;
            if !appium {
                return Ok(Service::Disabled);
            }
            // The SSH result is already known. A stalled Appium endpoint must
            // not turn it back into an SSH connection error.
            let channel = session.channel_open_direct_tcpip(HOST, 4723, HOST, 0);
            let Ok(Ok(channel)) = timeout_at(deadline, channel).await else {
                return Ok(Service::Unreachable);
            };
            Ok(
                match timeout_at(deadline, http(channel.into_stream(), false)).await {
                    Ok(Ok(())) => Service::Ready,
                    Ok(Err(_)) => Service::Unhealthy,
                    Err(_) => Service::Tcp,
                },
            )
        })
    }

    pub fn probe(&self, remote: &str, limit: Duration) -> Result<Vec<u8>> {
        runtime()?.block_on(async {
            timeout(limit, async {
                let session = self.connect().await?;
                let mut channel = session.channel_open_session().await?;
                channel.exec(true, remote).await?;
                channel.eof().await?;
                let mut output = Vec::new();
                loop {
                    match channel.wait().await {
                        Some(ChannelMsg::ExitStatus { exit_status: 0 }) => {
                            return Ok::<_, anyhow::Error>(output);
                        }
                        Some(ChannelMsg::Data { data }) => {
                            ensure!(
                                output.len() + data.len() <= 4 * 1024 * 1024,
                                "Guest output exceeds limit"
                            );
                            output.extend_from_slice(&data);
                        }
                        Some(ChannelMsg::ExitStatus { exit_status }) => {
                            bail!("Guest acceptance exited with {exit_status}")
                        }
                        Some(ChannelMsg::Failure | ChannelMsg::Close) | None => {
                            bail!("SSH closed before acceptance completed")
                        }
                        _ => {}
                    }
                }
            })
            .await
            .context("SSH verification timed out")?
        })
    }

    fn accept(&self, remote: &str, limit: Duration) -> Result<()> {
        self.probe(remote, limit)?;
        if self.pins.is_empty() {
            let key = self.observed.get().context("Missing SSH identity")?;
            let label = if self.port == 22 {
                HOST.to_owned()
            } else {
                format!("[{HOST}]:{}", self.port)
            };
            crate::publish(
                &self.file,
                format!("{label} {}\n", key.to_openssh()?).as_bytes(),
                false,
            )?;
        }
        Ok(())
    }
}

pub enum Acceptance {
    Builtin { ssh: Ssh, remote: String },
    Custom { argv: Vec<String>, home: PathBuf },
}
impl Acceptance {
    pub fn new(p: &Profile, d: &Value, installed: bool, layer: Option<&Value>) -> Result<Self> {
        if custom(d) {
            let port = p.ssh.context("Missing SSH port")?.to_string();
            let argv = d["acceptance"]
                .as_array()
                .context("Invalid acceptance")?
                .iter()
                .map(|v| {
                    Ok(v.as_str()
                        .context("Invalid acceptance argument")?
                        .replace("{state}", p.home.to_str().context("Non Unicode path")?)
                        .replace("{ssh_port}", &port))
                })
                .collect::<Result<Vec<_>>>()?;
            crate::plan::executable(&argv[0])?;
            return Ok(Self::Custom {
                argv,
                home: p.home.clone(),
            });
        }
        let ssh = Ssh::open(p, d, !installed)?;
        let remote = if p.os == "windows" {
            "powershell.exe -NoProfile -ExecutionPolicy Bypass -File C:/ProgramData/qemu-guests/verify.ps1".to_owned()
        } else {
            let mut checks = vec![];
            if !installed {
                let instance = layer
                    .and_then(|r| r["instance"].as_str())
                    .filter(|s| lease::valid_hex(s, 32))
                    .context("Missing Ubuntu clone identity")?;
                checks.push(r#"status=$(cloud-init status --format=json) && printf '%s' "$status" | python3 -c "import json,sys; sys.exit(json.load(sys.stdin)['status'] != 'done')""#.into());
                checks.push(format!(
                    "test \"$(cloud-init query v1.instance_id)\" = {instance}"
                ));
            }
            if p.service.is_none() {
                checks.push(
                    r#"test "$(dpkg --print-architecture)" = amd64 && /usr/bin/python3 -I -B -V"#
                        .into(),
                );
            }
            if p.service.is_some() || lease::exists(&p.home.join("runtime-requirements.json"))? {
                checks.push("sudo python3 /opt/qemu-guests/verify.py".into());
            }
            checks.join(" && ")
        };
        Ok(Self::Builtin { ssh, remote })
    }

    pub fn run(&self, limit: Duration) -> Result<()> {
        match self {
            Self::Builtin { ssh, remote } => ssh.accept(remote, limit),
            Self::Custom { argv, home } => custom_probe(home, argv, limit),
        }
    }
}

fn custom_probe(home: &Path, argv: &[String], limit: Duration) -> Result<()> {
    let log = File::options()
        .append(true)
        .create(true)
        .open(home.join("acceptance.log"))?;
    let mut child = command(&argv[0])
        .args(&argv[1..])
        .current_dir(home)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()
        .context("Cannot execute configured acceptance program")?;
    let deadline = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(
                status.success(),
                "Custom acceptance failed. See acceptance.log"
            );
            return Ok(());
        }
        if Instant::now() >= deadline {
            child.kill()?;
            child.wait()?;
            bail!("Custom acceptance timed out")
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, net::TcpListener};
    fn server(reply: String) -> u16 {
        let listener = TcpListener::bind((HOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            if reply.starts_with("HTTP") {
                let _ = stream.read(&mut [0; 1024]);
            }
            let _ = stream.write_all(reply.as_bytes());
        });
        port
    }
    #[test]
    fn fragmented_ssh_identification_needs_a_complete_banner() {
        let listener = TcpListener::bind((HOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let sender = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.write_all(b"SSH-2.").unwrap();
            std::thread::sleep(Duration::from_millis(25));
            stream.write_all(b"0-test\r\n").unwrap();
        });
        assert_eq!(banner(port), Service::Protocol);
        sender.join().unwrap();
        assert_eq!(banner(server("SSH-2.0-\r\n".into())), Service::Unhealthy);
        assert_eq!(
            banner(server("SSH-2.0-truncated".into())),
            Service::Unhealthy
        );
    }
    #[test]
    fn protocols_are_not_interchangeable() {
        assert_eq!(banner(server("hello".into())), Service::Unhealthy);
        assert_eq!(
            banner(server("SSH-2.0-example\r\n".into())),
            Service::Protocol
        );
        for (docker, body, expected) in [
            (true, "OK", Service::Ready),
            (false, "OK", Service::Unhealthy),
            (false, r#"{"value":{"ready":false}}"#, Service::Unhealthy),
            (false, r#"{"value":{"ready":true}}"#, Service::Ready),
        ] {
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            assert_eq!(endpoint(server(reply), docker), expected);
        }
    }
}
