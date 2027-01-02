//! Sanitized diagnostic probe for `com.xiaomi.bluetooth:LyraAccountApService`.
//!
//! Discovers nearby Xiaomi peers and prints strictly redacted metadata
//! (never printing SSIDs, PSKs, BSSIDs, tokens, or account identifiers) so
//! contributors can verify whether a peer advertises `LyraAccountApService`
//! / cellular hotspot collaboration capabilities before capturing live frames.

use std::time::Duration;

use mc_proto::did::DidShort;
use mc_proto::express::{
    LYRA_ACCOUNT_AP_DIST_HASH, LYRA_ACCOUNT_AP_SERVICE, LYRA_ACCOUNT_AP_SERVICE_ID,
};

/// Masks sensitive strings (SSID, BSSID, passphrase, token) down to length only.
#[must_use]
pub fn redact_secret(raw: &str) -> String {
    if raw.is_empty() {
        "<empty>".to_owned()
    } else {
        format!("<redacted len={}>", raw.len())
    }
}

/// Runs a sanitized `LyraAccountApService` probe and prints summary findings.
pub fn run_probe(
    self_did: DidShort,
    seconds: u64,
    peer_filter: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    println!("=== LyraAccountApService 实验性探测（脱敏输出）===");
    println!("目标服务: {LYRA_ACCOUNT_AP_SERVICE}");
    println!(
        "DistData 哈希: {LYRA_ACCOUNT_AP_DIST_HASH} (service_id={LYRA_ACCOUNT_AP_SERVICE_ID})"
    );
    println!(
        "官方 BLE GATT: service={} read={} write={}",
        mc_ble::transport::LYRA_GATT_SERVICE_UUID,
        mc_ble::transport::LYRA_GATT_CHAR_READ_UUID,
        mc_ble::transport::LYRA_GATT_CHAR_WRITE_UUID
    );
    if let Some(target) = peer_filter {
        println!("筛选目标: {}", redact_secret(target));
    }

    let timeout = Duration::from_secs(seconds.clamp(1, 30));
    match crate::native_send::discover_peers(self_did, None, timeout) {
        Ok(peers) if peers.is_empty() => {
            println!(
                "未在 {}s 内发现局域网设备（若跨网段或 AP 隔离，需通过 BLE 0xFCC0 控制面协商）。",
                timeout.as_secs()
            );
        }
        Ok(peers) => {
            println!("发现 {} 台候选设备（敏感字段已脱敏）:", peers.len());
            for peer in peers {
                println!(
                    "  - medium={:?} same_account={} device_type={:?} port={}",
                    peer.link_medium, peer.same_account, peer.device_type, peer.port
                );
            }
        }
        Err(error) => {
            println!("局域网发现不可用（受限环境或无广播）：{error}");
        }
    }
    println!(
        "提示：完整热点密码与 SSID 交互仍需真机抓包确认 NCMessageManager 载荷；本命令绝不打印凭据。"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_secret_never_leaks_value() {
        assert_eq!(redact_secret(""), "<empty>");
        let out = redact_secret("MySecretHotspotPSK!");
        assert!(!out.contains("MySecretHotspotPSK"));
        assert!(out.contains("len=19"));
    }
}
