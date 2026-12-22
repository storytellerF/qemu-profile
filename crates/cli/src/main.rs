use anyhow::{Context, Result, ensure};
use clap::{Args, Parser, Subcommand};
use qemu_profile_core::{
    Action, Catalog, Document, Engine, Failure, PRESETS, Request, python, runtime_dir,
};
use serde_json::json;
use std::{env, fs::File, io::Write, path::PathBuf, process::Command};

#[derive(Parser)]
#[command(
    version,
    about = "Local QEMU machine profiles and read-only screen capture"
)]
struct Cli {
    /// Emit machine-readable output.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Open the desktop application.
    Ui,
    /// Check local executables and compiled QEMU accelerators.
    Doctor,
    /// List saved profiles and existing work guest registrations.
    List,
    Status {
        machine: String,
    },
    /// Clone a stopped generic disk or use a reviewed template directory with --template.
    Clone {
        source: String,
        target: String,
        #[arg(long, conflicts_with = "template")]
        linked: bool,
        /// Interpret source as a template directory, target as a new saved work profile.
        #[arg(long)]
        template: bool,
        #[arg(long, requires = "template")]
        specialize: Option<PathBuf>,
    },
    /// Run an authenticated service check on an installed guest.
    Health {
        machine: String,
    },
    /// Inspect QEMU argv without launching. May contain private paths.
    Plan {
        machine: String,
    },
    /// Release only proven abandoned local records.
    Recover {
        machine: String,
        #[arg(long)]
        if_launch: Option<String>,
    },
    Preset {
        #[command(subcommand)]
        command: PresetCmd,
    },
    /// Save a new configuration without launching a VM.
    Create(Create),
    /// Review a file without saving or executing it.
    Validate {
        path: PathBuf,
    },
    /// Save a private copy, resolving source-relative paths.
    Import {
        path: PathBuf,
    },
    /// Replace a stopped profile using the revision returned by status.
    Edit {
        machine: String,
        path: PathBuf,
        #[arg(long)]
        if_revision: String,
    },
    /// Print the local configuration. May contain private data.
    Show {
        machine: String,
    },
    /// Install a trusted work guest or Alpine profile.
    Install(Target),
    Start(Target),
    /// Send an ACPI shutdown request. Never escalates automatically.
    Stop {
        machine: String,
        #[arg(long)]
        wait: bool,
        /// Immediately quit a verified native VM. Unsaved data can be lost.
        #[arg(long)]
        force: bool,
        #[arg(long)]
        if_launch: Option<String>,
    },
    /// Wait for a clean shutdown before starting again.
    Restart {
        machine: String,
        #[arg(long)]
        if_launch: Option<String>,
    },
    Screenshot {
        machine: String,
        #[arg(long)]
        if_launch: Option<String>,
        /// New PNG file or - for stdout.
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Start the read-only MCP Apps server over stdio.
    Mcp,
    /// Use the compatibility launcher directly, including clone, recover and plan.
    #[command(disable_help_flag = true)]
    Guest {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        arguments: Vec<std::ffi::OsString>,
    },
}

#[derive(Args)]
struct Target {
    machine: String,
    #[arg(long)]
    requirements: Option<PathBuf>,
}

#[derive(Subcommand)]
enum PresetCmd {
    List,
    /// Write a template to stdout for editing before import.
    Show {
        preset: String,
        #[arg(long)]
        name: String,
    },
}

#[derive(Args)]
struct Create {
    #[arg(long)]
    preset: String,
    #[arg(long)]
    name: String,
    #[arg(long)]
    cpus: Option<u32>,
    /// Memory in MiB.
    #[arg(long)]
    memory: Option<u32>,
    #[arg(long)]
    disk_size: Option<String>,
    /// Existing disk, cloud image or installer ISO, depending on the preset.
    #[arg(long)]
    image: Option<PathBuf>,
    #[arg(long,requires="image",value_parser=["raw","qcow2"])]
    format: Option<String>,
    #[arg(long)]
    iso: Option<PathBuf>,
    #[arg(long)]
    access_key: Option<PathBuf>,
    #[arg(long)]
    sha256: Option<String>,
    #[arg(long,value_parser=["tcg","kvm","whpx","hvf"])]
    accelerator: Option<String>,
}

fn create(c: &Catalog, args: Create) -> Result<Document> {
    let mut doc = c.draft(&args.preset, &args.name)?;
    let d = &mut doc.data;
    let alpine = doc.engine == Engine::Alpine;
    for (field, key, value) in [
        ("cpus", "VM_CPUS", args.cpus),
        ("memory", "VM_MEMORY", args.memory),
    ] {
        if let Some(v) = value {
            if alpine {
                d[key] = json!(v.to_string());
            } else {
                d[field] = json!(v);
            }
        }
    }
    if let Some(size) = args.disk_size {
        d[if alpine { "VM_DISK_SIZE" } else { "disk_size" }] = json!(size);
    }
    ensure!(
        doc.engine == Engine::Disk || (args.iso.is_none() && args.format.is_none()),
        "--iso and --format require --preset disk"
    );
    ensure!(
        !alpine || args.image.is_none(),
        "Alpine selects its own installation image"
    );
    ensure!(
        doc.engine == Engine::Work || (args.access_key.is_none() && args.sha256.is_none()),
        "Key and digest require a work preset"
    );
    if let Some(image) = args.image {
        let field = if doc.engine == Engine::Disk {
            "disk_image"
        } else if d["os"] == "ubuntu" {
            "base_image"
        } else {
            "installer_iso"
        };
        d[field] = json!(std::path::absolute(image)?);
    }
    if let Some(format) = args.format {
        d["format"] = json!(format);
    }
    if let Some(iso) = args.iso {
        d["installer_iso"] = json!(std::path::absolute(iso)?);
    }
    if let Some(key) = args.access_key {
        d["access_key"] = json!(std::path::absolute(key)?);
    }
    if let Some(sha) = args.sha256 {
        d["media_sha256"] = json!(sha);
    }
    if let Some(accel) = args.accelerator {
        match doc.engine {
            Engine::Disk => d["accelerator"] = json!(accel),
            Engine::Alpine => d["VM_ACCELERATOR"] = json!(accel),
            Engine::Work => {
                ensure!(
                    matches!(args.preset.as_str(), "ubuntu" | "windows"),
                    "This preset requires its own accelerator"
                );
                d["qemu_runtime"] = json!("system");
                d["qemu_args"] = json!(["-accel", accel]);
            }
        }
    }
    Ok(doc)
}

fn main() -> std::process::ExitCode {
    use std::process::ExitCode;
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) if err.use_stderr() && env::args_os().any(|v| v == "--json") => {
            eprintln!(
                "{}",
                json!({"ok":false,"code":"invalid_arguments","error":err.to_string()})
            );
            return ExitCode::from(2);
        }
        Err(err) => err.exit(),
    };
    let json = cli.json;
    match dispatch(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            if json {
                eprintln!(
                    "{}",
                    json!({"ok":false,"code":Failure::code(&err),"error":format!("{err:#}")})
                )
            } else {
                eprintln!("Error: {err:#}")
            }
            ExitCode::FAILURE
        }
    }
}

fn dispatch(cli: Cli) -> Result<()> {
    let c = Catalog::open()?;
    let run = |machine: String,
               action: Action,
               requirements: Option<PathBuf>,
               wait: bool,
               launch: Option<String>|
     -> Result<()> {
        let launch = c.execute_with_launch(
            &machine,
            &Request {
                action,
                requirements,
                wait,
                launch,
                revision: None,
            },
        )?;
        if cli.json {
            println!(
                "{}",
                json!({"ok":true,"launch":launch,"action":action,"machine":c.status(&machine)?})
            );
        } else {
            println!("{action:?} · {machine}");
        }
        Ok(())
    };
    let save = |doc: Document| -> Result<()> {
        let preview = c.preview(doc.clone(), None)?;
        let id = c.save(doc, None)?;
        if cli.json {
            println!("{}", json!({"id":id,"warnings":preview.warnings}));
        } else {
            println!("{} · {id}", preview.name);
            for s in preview.warnings {
                eprintln!("{s}");
            }
        }
        Ok(())
    };
    match cli.command {
        Cmd::Ui => {
            let exe = env::current_exe()?
                .with_file_name(format!("qemu-profile-gui{}", env::consts::EXE_SUFFIX));
            Command::new(exe)
                .spawn()
                .context("Install qemu-profile-gui beside the CLI")?;
        }
        Cmd::Doctor => println!("{}", serde_json::to_string_pretty(&c.doctor())?),
        Cmd::List => {
            let report = c.list()?;
            if cli.json {
                println!("{}", serde_json::to_string(&report)?);
            } else {
                println!("{:<26} {:<25} {:<12} STATE", "ID", "NAME", "OS");
                for m in report.machines {
                    println!(
                        "{:<26} {:<25} {:<12} {}{}",
                        m.id,
                        m.name,
                        m.os,
                        json!(m.live.state).as_str().unwrap_or("unknown"),
                        if !m.managed { " (read-only)" } else { "" }
                    );
                }
                for warning in report.warnings {
                    eprintln!("{warning}");
                }
            }
        }
        Cmd::Preset {
            command: PresetCmd::List,
        } => {
            if cli.json {
                println!("{}", serde_json::to_string(PRESETS)?);
            } else {
                for p in PRESETS {
                    println!("{:<24} {}", p.id, p.label);
                }
            }
        }
        Cmd::Preset {
            command: PresetCmd::Show { preset, name },
        } => print!("{}", c.draft(&preset, &name)?.text()?),
        Cmd::Show { machine } => print!("{}", c.document(&machine)?.text()?),
        Cmd::Status { machine } => {
            println!("{}", serde_json::to_string_pretty(&c.status(&machine)?)?)
        }
        Cmd::Validate { path } => println!(
            "{}",
            serde_json::to_string_pretty(&c.preview(Document::load(&path)?, None)?)?
        ),
        Cmd::Edit {
            machine,
            path,
            if_revision,
        } => {
            let previous = c.status(&machine)?;
            let mut doc = Document::load(&path)?;
            doc.revision = Some(if_revision);
            let id = c.save(doc, Some(&previous.id))?;
            if cli.json {
                println!(
                    "{}",
                    json!({"ok":true,"id":id,"revision":c.document(&id)?.revision})
                )
            } else {
                println!("{id}")
            }
        }
        Cmd::Import { path } => save(Document::load(&path)?)?,
        Cmd::Create(args) => save(create(&c, args)?)?,
        Cmd::Start(t) => run(t.machine, Action::Start, t.requirements, false, None)?,
        Cmd::Install(t) => run(t.machine, Action::Install, t.requirements, false, None)?,
        Cmd::Stop {
            machine,
            wait,
            force,
            if_launch,
        } => run(
            machine,
            if force { Action::Quit } else { Action::Stop },
            None,
            wait,
            if_launch,
        )?,
        Cmd::Restart { machine, if_launch } => {
            run(machine, Action::Restart, None, true, if_launch)?
        }
        Cmd::Recover { machine, if_launch } => {
            run(machine, Action::Recover, None, false, if_launch)?
        }
        Cmd::Clone {
            source,
            target,
            linked,
            template,
            specialize,
        } => {
            let id = if template {
                c.provision(
                    std::path::Path::new(&source),
                    &target,
                    specialize.as_deref(),
                    None,
                )?
            } else {
                c.clone_disk(
                    &source,
                    &target,
                    if linked {
                        qemu_profile_core::CloneMode::Linked
                    } else {
                        qemu_profile_core::CloneMode::Full
                    },
                    None,
                )?
            };
            if cli.json {
                println!(
                    "{}",
                    json!({"ok":true,"id":id,"mode":if linked||template{"linked"}else{"full"}})
                )
            } else {
                println!("{id}")
            }
        }
        Cmd::Health { machine } => {
            println!("{}", serde_json::to_string_pretty(&c.health(&machine)?)?)
        }
        Cmd::Plan { machine } => println!("{}", serde_json::to_string_pretty(&c.plan(&machine)?)?),
        Cmd::Screenshot {
            machine,
            output,
            if_launch,
        } => {
            let data = c.screenshot(&machine, if_launch.as_deref())?;
            if output.as_os_str() == "-" {
                std::io::stdout().lock().write_all(&data)?;
            } else {
                File::create_new(output)?.write_all(&data)?;
                if cli.json {
                    println!("{}", json!({"ok":true,"bytes":data.len()}));
                }
            }
        }
        Cmd::Mcp => {
            let status = Command::new("uv")
                .args(["run", "--script"])
                .arg(runtime_dir()?.join("scripts/status-server.py"))
                .env("QEMU_PROFILE_CLI", env::current_exe()?)
                .status()
                .context("Install uv to launch the MCP adapter")?;
            ensure!(status.success(), "MCP server exited with {status}");
        }
        Cmd::Guest { arguments } => {
            let status = Command::new(python())
                .args(["-B", "-X", "utf8"])
                .arg(runtime_dir()?.join("scripts/guest-vm.py"))
                .args(arguments)
                .status()?;
            if !status.success() {
                std::process::exit(status.code().unwrap_or(1));
            }
        }
    }
    Ok(())
}
