//! Cross-platform Stage 2 CLI probe for Xiaomi Lyra BLE (`0xFC66` + `0xFCC0`).
//!
//! Coordinates passive/active BLE scanning, pairing-free `0xFCC0` GATT server
//! advertising, optional `0xFC66` Service Data advertising (supporting offline
//! `0.0.0.0:0` mode), and outbound `0xFCC0` GATT client probing with `0x55AA`
//! framing. Never prints account tokens, private keys, or credentials.

use std::net::Ipv4Addr;

use mc_ble::{BleAdvertInfo, parse_ble_address};
use mc_identity::cloud_cert::IdentityCertBundle;
use mc_proto::platform::lyra_device_type;

/// Capability summary of the host Bluetooth LE adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct BleAdapterInfo {
    /// Formatted 48-bit Bluetooth address (`AA:BB:CC:DD:EE:FF`).
    pub address_formatted: String,
    /// Whether Bluetooth LE is supported.
    pub low_energy_supported: bool,
    /// Whether GATT Server / Peripheral advertising is supported.
    pub peripheral_role_supported: bool,
    /// Whether scanning / GATT Client role is supported.
    pub central_role_supported: bool,
    /// Whether BLE 5.0 Extended Advertising is supported.
    pub extended_advertising_supported: bool,
}

/// Operating mode selected by `mcl ble-probe --mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BleProbeMode {
    /// Run `0xFCC0` GATT server + `0xFC66` advert AND active BLE scanner concurrently.
    Both,
    /// Only run the active BLE scanner.
    Scan,
    /// Only run the `0xFCC0` GATT server + `0xFC66` advert.
    Server,
    /// Connect outbound to `--ble-addr` as a `0xFCC0` GATT client.
    Connect,
    /// Scan for the first same-account device matching local `uid_hash` and connect to its `0xFCC0` GATT server.
    AutoConnect,
    /// Run full Stage 3a BLE `Hello(MEDIUM_P2P)` -> `ServiceOffer` -> `AccountPair` -> `LinkUpgradeFrame` probe.
    P2pUpgrade,
}

/// Parsed CLI options for `mcl ble-probe`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct BleProbeOptions {
    /// Probe duration in seconds.
    pub seconds: u64,
    /// Operating mode.
    pub mode: BleProbeMode,
    /// Target 48-bit peer Bluetooth address (required for `--mode connect`).
    pub ble_addr: Option<u64>,
    /// Whether client mode sends a `LinkUpgradeFrame::ServerQuery` probe packet.
    pub send_query: bool,
    /// Whether client mode sends an initiator `Hello` greeting frame over `0x55AA`.
    pub send_hello: bool,
    /// Disables trailing IEEE 802.3 CRC-32 on outbound `0x55AA` packets for protocol probing.
    pub no_crc: bool,
    /// Forces `0xFC66` advertised IPv4/port to `0.0.0.0:0` to simulate no-Wi-Fi discovery.
    pub offline: bool,
    /// Optional service name override for `--mode p2p-upgrade`.
    pub service_override: Option<String>,
    /// Starts Autonomous GO immediately after `AccountPair` and sends `ServerAvailable`.
    pub proactive_go: bool,
    /// Sends a protected `ConnectionRequest` immediately after `AccountPair`.
    pub send_conn_req: bool,
    /// Explicit short DID override (8 uppercase hex chars).
    pub did_override: Option<String>,
    /// Explicit account hash override (4 uppercase hex chars).
    pub uid_hash_override: Option<String>,
    /// Explicit Lyra `device_type` override.
    pub device_type_override: Option<u8>,
    /// Explicit UDP/KCP port to advertise when not `--offline`.
    pub port: u16,
}

impl Default for BleProbeOptions {
    fn default() -> Self {
        Self {
            seconds: 30,
            mode: BleProbeMode::Both,
            ble_addr: None,
            send_query: false,
            send_hello: false,
            no_crc: false,
            offline: false,
            service_override: None,
            proactive_go: false,
            send_conn_req: false,
            did_override: None,
            uid_hash_override: None,
            device_type_override: None,
            port: 37_977,
        }
    }
}

/// Parses arguments passed after `mcl ble-probe`.
#[allow(clippy::too_many_lines)]
pub fn parse_ble_probe_args(args: &[String]) -> Result<BleProbeOptions, String> {
    let mut opts = BleProbeOptions::default();
    let mut idx = 0;
    while idx < args.len() {
        let arg = args[idx].as_str();
        match arg {
            "--seconds" => {
                let raw = args
                    .get(idx + 1)
                    .ok_or_else(|| "--seconds requires a number".to_owned())?;
                opts.seconds = raw
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --seconds value: `{raw}`"))?
                    .clamp(1, 300);
                idx += 2;
            }
            "--mode" => {
                let raw = args.get(idx + 1).ok_or_else(|| {
                    "--mode requires both|scan|server|connect|auto-connect|p2p-upgrade".to_owned()
                })?;
                opts.mode = match raw.to_ascii_lowercase().as_str() {
                    "both" => BleProbeMode::Both,
                    "scan" => BleProbeMode::Scan,
                    "server" => BleProbeMode::Server,
                    "connect" => BleProbeMode::Connect,
                    "auto-connect" => BleProbeMode::AutoConnect,
                    "p2p-upgrade" => BleProbeMode::P2pUpgrade,
                    other => {
                        return Err(format!(
                            "invalid --mode `{other}` (expected both|scan|server|connect|auto-connect|p2p-upgrade)"
                        ));
                    }
                };
                idx += 2;
            }
            "--ble-addr" => {
                let raw = args
                    .get(idx + 1)
                    .ok_or_else(|| "--ble-addr requires AA:BB:CC:DD:EE:FF".to_owned())?;
                let parsed =
                    parse_ble_address(raw).ok_or_else(|| format!("invalid --ble-addr `{raw}`"))?;
                opts.ble_addr = Some(parsed);
                idx += 2;
            }
            "--send-query" => {
                opts.send_query = true;
                idx += 1;
            }
            "--send-hello" => {
                opts.send_hello = true;
                idx += 1;
            }
            "--no-crc" => {
                opts.no_crc = true;
                idx += 1;
            }
            "--offline" => {
                opts.offline = true;
                idx += 1;
            }
            "--service" => {
                let raw = args
                    .get(idx + 1)
                    .ok_or_else(|| "--service requires a service name".to_owned())?;
                opts.service_override = Some(raw.trim().to_owned());
                idx += 2;
            }
            "--proactive-go" => {
                opts.proactive_go = true;
                idx += 1;
            }
            "--send-conn-req" => {
                opts.send_conn_req = true;
                idx += 1;
            }
            "--did" => {
                let raw = args
                    .get(idx + 1)
                    .ok_or_else(|| "--did requires 8 hex chars".to_owned())?;
                let trimmed = raw.trim().to_ascii_uppercase();
                if trimmed.len() != 8 || !trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
                    return Err(format!("invalid --did `{raw}` (expected 8 hex chars)"));
                }
                opts.did_override = Some(trimmed);
                idx += 2;
            }
            "--uid-hash" => {
                let raw = args
                    .get(idx + 1)
                    .ok_or_else(|| "--uid-hash requires 4 hex chars".to_owned())?;
                let trimmed = raw.trim().to_ascii_uppercase();
                if trimmed.len() != 4 || !trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
                    return Err(format!("invalid --uid-hash `{raw}` (expected 4 hex chars)"));
                }
                opts.uid_hash_override = Some(trimmed);
                idx += 2;
            }
            "--device-type" => {
                let raw = args
                    .get(idx + 1)
                    .ok_or_else(|| "--device-type requires a u8 integer".to_owned())?;
                opts.device_type_override = Some(
                    raw.parse::<u8>()
                        .map_err(|_| format!("invalid --device-type `{raw}`"))?,
                );
                idx += 2;
            }
            "--port" => {
                let raw = args
                    .get(idx + 1)
                    .ok_or_else(|| "--port requires a u16 port".to_owned())?;
                opts.port = raw
                    .parse::<u16>()
                    .map_err(|_| format!("invalid --port `{raw}`"))?;
                idx += 2;
            }
            other => {
                return Err(format!("unknown option `{other}` for `ble-probe`"));
            }
        }
    }
    if opts.mode == BleProbeMode::Connect && opts.ble_addr.is_none() {
        return Err("--mode connect requires --ble-addr AA:BB:CC:DD:EE:FF".to_owned());
    }
    Ok(opts)
}

/// Picks a non-loopback local IPv4 address for online `0xFC66` advertising.
fn pick_primary_lan_ipv4() -> Option<Ipv4Addr> {
    let addrs = if_addrs::get_if_addrs().ok()?;
    let mut fallback = None;
    for iface in addrs {
        if let std::net::IpAddr::V4(ip) = iface.addr.ip()
            && !ip.is_loopback()
            && !ip.is_unspecified()
            && !ip.is_link_local()
        {
            if iface.name.to_ascii_lowercase().contains("wlan")
                || iface.name.to_ascii_lowercase().contains("wi-fi")
            {
                return Some(ip);
            }
            if fallback.is_none() && ip.is_private() {
                fallback = Some(ip);
            }
        }
    }
    fallback
}

/// Resolves the local `0xFC66` advertisement payload from saved identity or CLI overrides.
///
/// Never exposes account tokens, passwords, or private keys.
#[must_use]
pub fn resolve_local_fc66_advert(opts: &BleProbeOptions) -> BleAdvertInfo {
    let bundle = IdentityCertBundle::load(&IdentityCertBundle::default_path()).ok();
    let did = opts
        .did_override
        .clone()
        .or_else(|| bundle.as_ref().map(|b| b.did_short.to_ascii_uppercase()))
        .unwrap_or_else(|| "0F1E2D3C".to_owned());
    let uid_hash_hex = opts
        .uid_hash_override
        .clone()
        .or_else(|| bundle.as_ref().map(|b| b.uid_hash_hex.to_ascii_uppercase()))
        .unwrap_or_else(|| "0000".to_owned());
    let device_type = opts
        .device_type_override
        .or_else(|| {
            bundle
                .as_ref()
                .and_then(|b| u8::try_from(b.device_type).ok())
        })
        .unwrap_or_else(lyra_device_type);

    let (ip, port) = if opts.offline {
        (None, None)
    } else {
        let lan_ip = pick_primary_lan_ipv4();
        (lan_ip, lan_ip.map(|_| opts.port))
    };

    BleAdvertInfo {
        version: 2,
        flags: 0,
        device_type,
        did,
        uid_hash_hex,
        extra_bytes: [0_u8; 9],
        ip,
        port,
    }
}

/// Runs the Stage 2 `mcl ble-probe` diagnostic command.
pub fn run_ble_probe(args: &[String]) -> Result<(), String> {
    let opts = parse_ble_probe_args(args)?;
    #[cfg(windows)]
    {
        crate::ble_winrt::run_probe(&opts)
    }
    #[cfg(not(windows))]
    {
        let advert = resolve_local_fc66_advert(&opts);
        println!(
            "[ble-probe] 当前平台不运行 WinRT BLE 探测（拟广播 did={} uid_hash={} type={} ip={:?} port={:?}）。",
            advert.did, advert.uid_hash_hex, advert.device_type, advert.ip, advert.port
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ble_probe_options_and_validates_connect_mode() {
        let args: Vec<String> = [
            "--seconds",
            "15",
            "--mode",
            "connect",
            "--ble-addr",
            "AA:BB:CC:DD:EE:FF",
            "--send-query",
            "--offline",
            "--did",
            "c01fddf5",
            "--uid-hash",
            "af5f",
            "--device-type",
            "21",
            "--port",
            "40000",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        let opts = parse_ble_probe_args(&args).expect("parse valid args");
        assert_eq!(opts.seconds, 15);
        assert_eq!(opts.mode, BleProbeMode::Connect);
        assert_eq!(opts.ble_addr, Some(0xAA_BB_CC_DD_EE_FF));
        assert!(opts.send_query);
        assert!(opts.offline);
        assert_eq!(opts.did_override.as_deref(), Some("C01FDDF5"));
        assert_eq!(opts.uid_hash_override.as_deref(), Some("AF5F"));
        assert_eq!(opts.device_type_override, Some(21));
        assert_eq!(opts.port, 40_000);

        let missing_addr: Vec<String> = ["--mode", "connect"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        assert!(parse_ble_probe_args(&missing_addr).is_err());

        let bad_mode: Vec<String> = ["--mode", "bogus"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        assert!(parse_ble_probe_args(&bad_mode).is_err());

        let auto_args: Vec<String> = ["--mode", "auto-connect", "--send-hello", "--no-crc"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let auto_opts = parse_ble_probe_args(&auto_args).expect("parse auto-connect args");
        assert_eq!(auto_opts.mode, BleProbeMode::AutoConnect);
        assert!(auto_opts.send_hello);
        assert!(auto_opts.no_crc);
        assert!(auto_opts.ble_addr.is_none());

        let p2p_args: Vec<String> = [
            "--mode",
            "p2p-upgrade",
            "--service",
            "pcmanager:miLyraShareTransfer",
            "--proactive-go",
            "--send-conn-req",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        let p2p_opts = parse_ble_probe_args(&p2p_args).expect("parse p2p-upgrade args");
        assert_eq!(p2p_opts.mode, BleProbeMode::P2pUpgrade);
        assert_eq!(
            p2p_opts.service_override.as_deref(),
            Some("pcmanager:miLyraShareTransfer")
        );
        assert!(p2p_opts.proactive_go);
        assert!(p2p_opts.send_conn_req);
    }

    #[test]
    fn offline_flag_zeroes_fc66_endpoint() {
        let opts = BleProbeOptions {
            offline: true,
            did_override: Some("11223344".to_owned()),
            uid_hash_override: Some("ABCD".to_owned()),
            device_type_override: Some(21),
            ..BleProbeOptions::default()
        };
        let advert = resolve_local_fc66_advert(&opts);
        assert_eq!(advert.did, "11223344");
        assert_eq!(advert.uid_hash_hex, "ABCD");
        assert_eq!(advert.device_type, 21);
        assert_eq!(advert.ip, None);
        assert_eq!(advert.port, None);
    }
}
