//! `mcl` — the mi-connect-lite command line entry point.
//!
//! This binary is the only executable in the workspace. Milestone M0 gives it
//! just enough surface to prove the crates link and to make the crate split
//! inspectable; later milestones add `discover`, `import`, `receive` and
//! `serve` subcommands on top of the same skeleton.

use std::process::ExitCode;

/// Workspace version, injected by Cargo at build time.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Crate inventory: name and responsibility for every workspace crate.
///
/// Kept as data rather than generated so `mcl crates` works even when a crate
/// is feature-gated out of the dependency graph.
const CRATES: &[(&str, &str)] = &[
    (mc_proto::CRATE, mc_proto::ROLE),
    (mc_discovery::CRATE, mc_discovery::ROLE),
    (mc_identity::CRATE, mc_identity::ROLE),
    (mc_transport::CRATE, mc_transport::ROLE),
    (mc_channel::CRATE, mc_channel::ROLE),
    (mc_express::CRATE, mc_express::ROLE),
    (mc_clipboard::CRATE, mc_clipboard::ROLE),
    (mc_ble::CRATE, mc_ble::ROLE),
];

/// Milestone roadmap, mirroring the plan the daemon is being built against.
const MILESTONES: &[(&str, &str)] = &[
    ("M0", "workspace scaffold"),
    ("M1", "mc-proto: TLV, frame headers, mDNS app data codecs"),
    ("M2", "mc-discovery: browse and advertise _lyra-mdns._udp"),
    ("M3", "mc-identity: trust material import, device identity"),
    (
        "M4",
        "mc-transport: TCP endpoint, reliable delivery, frame encryption",
    ),
    ("M5", "mc-channel: service channel create/confirm/negotiate"),
    ("M6", "mc-express: receive files end to end"),
    ("M7", "mc-daemon: launchd background service"),
    ("M8", "mc-express: send files to the phone"),
    ("M9", "mc-clipboard: cross-device clipboard sync"),
];

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = args.first().map_or("help", String::as_str);

    match command {
        "--version" | "-V" | "version" => {
            println!("mcl {VERSION}");
        }
        "crates" => {
            let width = CRATES.iter().map(|(name, _)| name.len()).max().unwrap_or(0);
            for (name, role) in CRATES {
                println!("{name:<width$}  {role}");
            }
        }
        "plan" => {
            for (id, summary) in MILESTONES {
                println!("{id}  {summary}");
            }
        }
        "did" => {
            let mut form = None;
            let mut value = None;
            for arg in args.iter().skip(1) {
                match arg.as_str() {
                    "--long" => form = Some(Form::Long),
                    "--short" => form = Some(Form::Short),
                    other if other.starts_with('-') => {
                        eprintln!("mcl: unknown option `{other}`");
                        return ExitCode::FAILURE;
                    }
                    other => value = Some(other),
                }
            }
            let Some(value) = value else {
                eprintln!("mcl: `did` needs a device id");
                return ExitCode::FAILURE;
            };
            match show_did(value, form) {
                Ok(()) => {}
                Err(err) => {
                    eprintln!("mcl: {err}");
                    return ExitCode::FAILURE;
                }
            }
        }
        "help" | "--help" | "-h" => print_help(),
        other => {
            eprintln!("mcl: unknown command `{other}`");
            eprintln!("try `mcl help`");
            return ExitCode::FAILURE;
        }
    }

    ExitCode::SUCCESS
}

fn print_help() {
    println!("mcl {VERSION} — Xiaomi HyperConnect (lyra) daemon");
    println!();
    println!("USAGE:");
    println!("    mcl <COMMAND>");
    println!();
    println!("COMMANDS:");
    println!("    crates      list workspace crates and their responsibilities");
    println!("    did <id>    decode a lyra device id (--long / --short to disambiguate)");
    println!("    plan        print the milestone roadmap");
    println!("    version     print the version");
    println!("    help        print this message");
}

/// Which textual form a device id argument is in.
///
/// Both forms are exactly eight characters, so they cannot be told apart by
/// length. The default rule is that an all-uppercase-hex argument is read as a
/// short id, because the chance of a random six-byte long id happening to be
/// eight uppercase hex characters is about one in 370,000. `--long` and
/// `--short` override the guess.
#[derive(Debug, Clone, Copy)]
enum Form {
    Long,
    Short,
}

/// Decodes either device-id form and prints everything derived from it.
fn show_did(value: &str, form: Option<Form>) -> Result<(), mc_proto::did::DidError> {
    let looks_like_hex = value
        .chars()
        .all(|c| c.is_ascii_digit() || c.is_ascii_uppercase());
    let use_long = match form {
        Some(Form::Long) => true,
        Some(Form::Short) => false,
        None => !looks_like_hex,
    };

    let short = if use_long {
        let long = mc_proto::did::DidLong::parse(value)?;
        println!("long        {long}");
        println!("bytes       {}", hex(long.as_bytes()));
        println!("trailer     {}", hex(&long.trailer()));
        long.short()
    } else {
        mc_proto::did::DidShort::parse(value)?
    };
    println!("short       {short}");
    println!("instance    {}", short.mdns_instance());
    println!("hostname    {}", short.mdns_hostname());
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        // Writing into a String cannot fail.
        let _ = write!(out, "{byte:02X}");
    }
    out
}
