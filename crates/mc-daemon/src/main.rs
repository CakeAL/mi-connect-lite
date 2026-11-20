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
    println!("    plan        print the milestone roadmap");
    println!("    version     print the version");
    println!("    help        print this message");
}
