//! Admission for user-supplied work guest hardware. Managed settings have a
//! single writer. QEMU keyval escapes a literal comma by doubling it.
use crate::{platform, profile::Profile};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};
use uuid::Uuid;

#[derive(Default)]
pub struct Hardware {
    pub accelerator: Option<String>,
    pub uuid: Option<Uuid>,
    pub ports: Vec<u16>,
    options: HashSet<String>,
    ids: HashSet<String>,
    devices: HashSet<String>,
    drives: Vec<String>,
    attachments: Vec<String>,
    disks: usize,
    forwards: usize,
    network: Option<String>,
    adapters: Vec<String>,
    vars: bool,
}

/// A zero byte cannot occur in argv and can safely stand for an escaped comma.
fn fields(value: &str) -> Result<HashMap<String, String>> {
    let mut map = HashMap::new();
    for part in value.replace(",,", "\0").split(',') {
        let (key, v) = part.split_once('=').context("Ambiguous QEMU option")?;
        ensure!(
            !key.is_empty()
                && !v.is_empty()
                && map.insert(key.to_owned(), v.replace('\0', ",")).is_none(),
            "Duplicate or empty QEMU property"
        );
    }
    Ok(map)
}

impl Hardware {
    fn once(&mut self, key: &str) -> Result<()> {
        ensure!(
            self.options.insert(key.to_owned()),
            "Duplicate QEMU option -{key}"
        );
        Ok(())
    }

    fn accel(&mut self, accel: &str) -> Result<()> {
        ensure!(
            matches!(accel, "tcg" | "kvm" | "whpx") && self.accelerator.is_none(),
            "Select one supported accelerator without fallback"
        );
        self.accelerator = Some(accel.to_owned());
        Ok(())
    }

    fn id(&mut self, id: &str) -> Result<()> {
        ensure!(
            !id.is_empty() && self.ids.insert(id.to_owned()),
            "Duplicate device ID"
        );
        Ok(())
    }

    fn drive(&mut self, p: &Profile, value: &str, check: bool) -> Result<()> {
        let opts = fields(value)?;
        ensure!(
            opts.keys().all(|k| matches!(
                k.as_str(),
                "file"
                    | "format"
                    | "interface"
                    | "if"
                    | "id"
                    | "media"
                    | "readonly"
                    | "read-only"
                    | "index"
                    | "bus"
                    | "unit"
                    | "cache"
                    | "discard"
                    | "aio"
                    | "detect-zeroes"
                    | "serial"
                    | "snapshot"
            )),
            "Unsupported managed drive option"
        );
        let get = |k: &str| opts.get(k).map(String::as_str);
        let file = Path::new(get("file").context("Drive needs file")?);
        ensure!(
            file.is_absolute()
                && !file
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir)),
            "Drive file must have an absolute path"
        );
        ensure!(
            !(get("read-only").is_some() && get("readonly").is_some())
                && get("snapshot").unwrap_or("off") == "off",
            "Ambiguous drive write policy"
        );
        let ro = get("readonly")
            .or_else(|| get("read-only"))
            .unwrap_or("off");
        let interface = get("if").unwrap_or("ide");
        if let Some(id) = get("id") {
            self.id(id)?;
        }
        if interface == "none" {
            self.drives
                .push(get("id").context("Drive requires a device ID")?.to_owned());
        }
        if file == p.home.join("disk.qcow2") {
            ensure!(
                get("format") == Some("qcow2")
                    && ro == "off"
                    && get("media").unwrap_or("disk") == "disk"
                    && matches!(interface, "ide" | "virtio" | "scsi" | "none"),
                "The work disk must be a persistent writable QCOW2 drive"
            );
            self.disks += 1;
        } else if ro == "on" {
            ensure!(
                matches!(get("format"), Some("raw" | "qcow2")),
                "Specify the format of read-only media"
            );
            if check {
                platform::plain(file).context("Missing read-only drive or firmware")?;
            }
        } else {
            ensure!(
                !self.vars
                    && file == p.home.join("vars.fd")
                    && interface == "pflash"
                    && ro == "off"
                    && get("format") == Some("raw"),
                "Unexpected writable drive. Use per-guest vars.fd for UEFI"
            );
            if check {
                ensure!(
                    platform::file_info(file)?.links == 1,
                    "Shared writable firmware"
                );
            }
            self.vars = true;
        }
        Ok(())
    }

    fn network(&mut self, p: &Profile, value: &str) -> Result<()> {
        self.once("netdev")?;
        let mut parts = value.split(',');
        ensure!(
            parts.next() == Some("user"),
            "Work guests require user networking"
        );
        for part in parts {
            let (key, v) = part.split_once('=').context("Invalid network property")?;
            match key {
                "id" => {
                    ensure!(self.network.is_none(), "Repeated network ID");
                    self.id(v)?;
                    self.network = Some(v.into())
                }
                "hostfwd" => {
                    let (local, guest) = v
                        .strip_prefix("tcp:127.0.0.1:")
                        .and_then(|v| v.split_once("-:"))
                        .context("Use only loopback TCP forwards")?;
                    let local = local.parse::<u16>()?;
                    let guest = guest.parse::<u16>()?;
                    ensure!(
                        local != 0
                            && guest != 0
                            && !self.ports.contains(&local)
                            && p.service != Some(local)
                            && p.qmp != Some(local),
                        "Conflicting forwarded port"
                    );
                    self.ports.push(local);
                    if Some(local) == p.ssh && guest == 22 {
                        self.forwards += 1;
                    }
                }
                "restrict" | "ipv6" | "ipv4" | "hostname" | "net" | "dhcpstart" | "dns" => {}
                _ => bail!("Unsupported work network property"),
            }
        }
        Ok(())
    }

    fn device(&mut self, value: &str) -> Result<()> {
        ensure!(self.devices.insert(value.into()), "Duplicate QEMU device");
        let (kind, options) = value.split_once(',').unwrap_or((value, ""));
        ensure!(
            !kind.is_empty() && !kind.contains('='),
            "Expected explicit device model"
        );
        if !options.is_empty() {
            let map = fields(options)?;
            if let Some(id) = map.get("id") {
                self.id(id)?;
            }
            if let Some(id) = map.get("drive") {
                self.attachments.push(id.clone());
            }
            if let Some(id) = map.get("netdev") {
                self.adapters.push(id.clone());
            }
        }
        Ok(())
    }

    pub fn parse(p: &Profile, args: &[String], check: bool) -> Result<Self> {
        let mut hw = Self::default();
        let mut iter = args.iter();
        while let Some(arg) = iter.next() {
            let name = arg
                .strip_prefix("--")
                .or_else(|| arg.strip_prefix('-'))
                .context("Unexpected positional QEMU argument")?;
            match name {
                "enable-kvm" => {
                    hw.accel("kvm")?;
                    continue;
                }
                "usb" | "no-reboot" | "nodefaults" | "no-hpet" => {
                    hw.once(name)?;
                    continue;
                }
                _ => {}
            }
            let v = iter
                .next()
                .filter(|v| !v.starts_with('-') && !v.is_empty())
                .context("Missing QEMU option value")?;
            match name {
                "uuid" => {
                    hw.once(name)?;
                    let uuid = Uuid::parse_str(v)?;
                    ensure!(!uuid.is_nil(), "Invalid system UUID");
                    hw.uuid = Some(uuid);
                }
                "drive" => hw.drive(p, v, check)?,
                "netdev" => hw.network(p, v)?,
                "device" => hw.device(v)?,
                "accel" => hw.accel(
                    v.split(',')
                        .next()
                        .unwrap_or_default()
                        .trim_start_matches("accel="),
                )?,
                "machine" | "M" => {
                    hw.once("machine")?;
                    for part in v.split(',') {
                        if let Some(accel) = part.strip_prefix("accel=") {
                            hw.accel(accel)?
                        }
                        ensure!(
                            !matches!(
                                part.split('=').next(),
                                Some(
                                    "memory"
                                        | "smp"
                                        | "memory-backend"
                                        | "memdev"
                                        | "kernel"
                                        | "initrd"
                                )
                            ),
                            "Managed machine resources cannot be overridden"
                        );
                    }
                }
                "bios" => {
                    hw.once(name)?;
                    if check {
                        platform::plain(Path::new(v)).context("Missing BIOS")?;
                    }
                }
                "cpu" | "vga" | "boot" | "rtc" | "smbios" | "k" | "L" => hw.once(name)?,
                _ => bail!("Unsupported or managed QEMU option in hardware_args or qemu_args"),
            }
        }
        ensure!(
            hw.disks == 1
                && hw
                    .drives
                    .iter()
                    .all(|id| hw.attachments.iter().filter(|v| v == &id).count() == 1),
            "Attach exactly one persistent work disk and each detached drive once"
        );
        ensure!(
            hw.forwards == 1
                && hw.network.is_some()
                && hw.adapters.len() == 1
                && hw.network.as_ref() == hw.adapters.first(),
            "Attach exactly one work network with the configured SSH forward"
        );
        Ok(hw)
    }
}
