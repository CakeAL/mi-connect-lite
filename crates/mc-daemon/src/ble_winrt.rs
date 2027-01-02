//! Native Windows `WinRT` BLE `0xFC66` advertising, active scanning, and
//! pairing-free `0xFCC0` GATT server/client backend (zero `unsafe`).

use std::collections::HashSet;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Devices::Bluetooth::Advertisement::{
    BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementWatcher,
    BluetoothLEScanningMode,
};
use windows::Devices::Bluetooth::GenericAttributeProfile::{
    GattCharacteristicProperties, GattClientCharacteristicConfigurationDescriptorValue,
    GattCommunicationStatus, GattLocalCharacteristic, GattLocalCharacteristicParameters,
    GattProtectionLevel, GattServiceProvider, GattServiceProviderAdvertisementStatus,
    GattServiceProviderAdvertisementStatusChangedEventArgs,
    GattServiceProviderAdvertisingParameters, GattSession, GattSubscribedClient,
    GattValueChangedEventArgs, GattWriteOption, GattWriteRequestedEventArgs,
};
use windows::Devices::Bluetooth::{
    BluetoothAdapter, BluetoothCacheMode, BluetoothConnectionStatus, BluetoothError,
    BluetoothLEDevice,
};
use windows::Foundation::TypedEventHandler;
use windows::Storage::Streams::{DataReader, DataWriter, IBuffer};
use windows::core::GUID;

use mc_ble::transport::{BleLinkFraming, decode_ble_packet};
use mc_ble::{
    BleAdvertInfo, XIAOMI_BLE_COMPANY_ID, XiaomiMfgAdvert, encode_fc66_wire, format_ble_address,
    parse_fc66_relaxed, parse_xiaomi_mfg,
};
use mc_proto::hello::Hello;
use mc_proto::link_upgrade::{
    ConnectMediumClientConfig, LinkUpgradeFrame, MEDIUM_P2P, ServerQueryFrame,
};

use crate::ble_probe::{BleAdapterInfo, BleProbeMode, BleProbeOptions, resolve_local_fc66_advert};

/// `0000fc66-0000-1000-8000-00805f9b34fb` (`0xFC66` passive/offline discovery service).
pub const GUID_FC66_SERVICE: GUID = GUID::from_u128(0x0000_fc66_0000_1000_8000_0080_5f9b_34fb);
/// `0000fcc0-36a2-11ea-8467-484d7e99a198` (full Lyra `0xFCC0` GATT control service).
pub const GUID_FCC0_SERVICE_FULL: GUID = GUID::from_u128(0x0000_fcc0_36a2_11ea_8467_484d_7e99_a198);
/// `0000fcc0-0000-1000-8000-00805f9b34fb` (short-form `0xFCC0` GATT service exposed by `HyperOS`).
pub const GUID_FCC0_SERVICE_SHORT: GUID =
    GUID::from_u128(0x0000_fcc0_0000_1000_8000_0080_5f9b_34fb);
/// `00000001-09da-4bed-9652-f507366fcfc5`: Server Read / **Client Write** (`Write | WriteWithoutResponse`, `Plain`).
pub const GUID_FCC0_CHAR_CLIENT_WRITE: GUID =
    GUID::from_u128(0x0000_0001_09da_4bed_9652_f507_366f_cfc5);
/// `00000002-09da-4bed-9652-f507366fcfc5`: Server Write (Notify) / **Client Subscribe** (`Notify`, `Plain`).
pub const GUID_FCC0_CHAR_SERVER_NOTIFY: GUID =
    GUID::from_u128(0x0000_0002_09da_4bed_9652_f507_366f_cfc5);

const AD_TYPE_SERVICE_DATA_16: u8 = 0x16;
const FC66_UUID_LE: [u8; 2] = [0x66, 0xFC];
const FCC0_UUID_LE: [u8; 2] = [0xC0, 0xFC];

/// Formats bytes as lowercase hex, truncated to `limit` bytes.
fn hex_preview(bytes: &[u8], limit: usize) -> String {
    let shown = bytes.len().min(limit);
    let mut out = String::with_capacity(shown * 2 + 4);
    for b in &bytes[..shown] {
        let _ = write!(out, "{b:02x}");
    }
    if bytes.len() > shown {
        out.push_str("...");
    }
    out
}

/// Reads all bytes out of a `WinRT` `IBuffer`.
fn read_ibuffer(buffer: &IBuffer) -> Option<Vec<u8>> {
    let len = buffer.Length().ok()? as usize;
    let reader = DataReader::FromBuffer(buffer).ok()?;
    let mut bytes = vec![0_u8; len];
    reader.ReadBytes(&mut bytes).ok()?;
    Some(bytes)
}

/// Wraps a byte slice into a `WinRT` `IBuffer`.
fn bytes_to_ibuffer(bytes: &[u8]) -> Result<IBuffer, String> {
    let writer = DataWriter::new().map_err(|e| format!("DataWriter::new 失败：{e}"))?;
    writer
        .WriteBytes(bytes)
        .map_err(|e| format!("DataWriter::WriteBytes 失败：{e}"))?;
    writer
        .DetachBuffer()
        .map_err(|e| format!("DataWriter::DetachBuffer 失败：{e}"))
}

/// Formats a `GattServiceProviderAdvertisementStatus` value for logs.
fn gatt_adv_status_label(status: GattServiceProviderAdvertisementStatus) -> &'static str {
    if status == GattServiceProviderAdvertisementStatus::Created {
        "Created"
    } else if status == GattServiceProviderAdvertisementStatus::Stopped {
        "Stopped"
    } else if status == GattServiceProviderAdvertisementStatus::Started {
        "Started"
    } else if status == GattServiceProviderAdvertisementStatus::Aborted {
        "Aborted"
    } else if status == GattServiceProviderAdvertisementStatus::StartedWithoutAllAdvertisementData {
        "StartedWithoutAllAdvertisementData"
    } else {
        "Unknown"
    }
}

/// Summarizes a decoded `0x55AA` frame payload for diagnostic printing.
fn summarize_payload(payload: &[u8]) -> String {
    if let Ok(hello) = Hello::parse(payload) {
        return format!(
            "Hello(role={}, did={}, account={}, type={}, name={})",
            hello.role,
            hello.device.device_id,
            hello.device.account_hash,
            hello.device.device_type,
            hello.device.name
        );
    }
    match LinkUpgradeFrame::decode(payload) {
        Ok(LinkUpgradeFrame::ServerAvailable(avail)) => {
            let ssid = avail.wifi_p2p().map_or("<none>", |cfg| cfg.ssid.as_str());
            format!(
                "LinkUpgradeFrame::ServerAvailable(available={}, status={}, ssid={ssid})",
                avail.available, avail.status
            )
        }
        Ok(LinkUpgradeFrame::ServerQuery(query)) => format!(
            "LinkUpgradeFrame::ServerQuery(can_be_server={}, can_be_client={}, flags={})",
            query.can_be_server, query.can_be_client, query.flags
        ),
        Ok(LinkUpgradeFrame::ClientIntroduction(intro)) => format!(
            "LinkUpgradeFrame::ClientIntroduction(reuse={}, mac={}, id_len={})",
            intro.reuse_existing,
            intro.mac_addr,
            intro.client_id.len()
        ),
        Ok(LinkUpgradeFrame::ClientIntroductionAck(ack)) => format!(
            "LinkUpgradeFrame::ClientIntroductionAck(ack_len={})",
            ack.ack_data.len()
        ),
        Err(_) => {
            if payload.first() == Some(&mc_proto::announce::KIND) {
                format!("Kind-17({}B): {}", payload.len(), hex_preview(payload, 96))
            } else if payload.first() == Some(&41) {
                format!("Kind-41({}B): {}", payload.len(), hex_preview(payload, 96))
            } else {
                format!("raw({}B): {}", payload.len(), hex_preview(payload, 96))
            }
        }
    }
}

/// Polls a `GattServiceProvider`'s advertisement status for up to 300ms so
/// logs reflect the settled state (`Started`) instead of transient `Aborted`.
fn wait_settled_adv_status(
    provider: &GattServiceProvider,
) -> GattServiceProviderAdvertisementStatus {
    let deadline = Instant::now() + Duration::from_millis(300);
    loop {
        let status = provider
            .AdvertisementStatus()
            .unwrap_or(GattServiceProviderAdvertisementStatus::Aborted);
        if status == GattServiceProviderAdvertisementStatus::Started
            || status == GattServiceProviderAdvertisementStatus::StartedWithoutAllAdvertisementData
            || Instant::now() >= deadline
        {
            return status;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Queries the default Windows Bluetooth LE adapter and its capabilities.
pub fn query_ble_adapter() -> Result<BleAdapterInfo, String> {
    let adapter = BluetoothAdapter::GetDefaultAsync()
        .map_err(|e| format!("无法获取默认蓝牙适配器（请确认蓝牙已开启）：{e}"))?
        .join()
        .map_err(|e| format!("等待默认蓝牙适配器失败（请确认蓝牙已开启）：{e}"))?;
    let addr = adapter
        .BluetoothAddress()
        .map_err(|e| format!("读取蓝牙地址失败：{e}"))?;
    Ok(BleAdapterInfo {
        address_formatted: format_ble_address(addr),
        low_energy_supported: adapter.IsLowEnergySupported().unwrap_or(false),
        peripheral_role_supported: adapter.IsPeripheralRoleSupported().unwrap_or(false),
        central_role_supported: adapter.IsCentralRoleSupported().unwrap_or(false),
        extended_advertising_supported: adapter.IsExtendedAdvertisingSupported().unwrap_or(false),
    })
}

/// Event emitted by [`WindowsBleScanner`].
#[derive(Debug, Clone)]
pub enum BleScanEvent {
    /// Xiaomi `0xFC66` Service Data advertisement.
    Fc66 {
        /// Peer 48-bit Bluetooth address.
        ble_addr: u64,
        /// RSSI in dBm.
        rssi: i16,
        /// Parsed `0xFC66` payload (if valid v2).
        advert: Option<BleAdvertInfo>,
        /// Raw bytes following UUID `0xFC66`.
        raw_hex: String,
    },
    /// Xiaomi `0xFCC0` Service Data section.
    Fcc0ServiceData {
        /// Peer 48-bit Bluetooth address.
        ble_addr: u64,
        /// RSSI in dBm.
        rssi: i16,
        /// Raw bytes following UUID `0xFCC0`.
        raw_hex: String,
    },
    /// Advertisement explicitly listing `0xFC66` or `0xFCC0` service UUID.
    ServiceUuid {
        /// Peer 48-bit Bluetooth address.
        ble_addr: u64,
        /// RSSI in dBm.
        rssi: i16,
        /// Matched service UUID.
        uuid: GUID,
    },
    /// Xiaomi `ManufacturerData` (`0x038F`).
    XiaomiManufacturer {
        /// Peer 48-bit Bluetooth address.
        ble_addr: u64,
        /// RSSI in dBm.
        rssi: i16,
        /// Parsed Xiaomi manufacturer record.
        parsed: XiaomiMfgAdvert,
        /// Raw manufacturer bytes.
        raw_hex: String,
    },
}

/// Active `WinRT` BLE scanner reporting Xiaomi `0xFC66`, `0xFCC0`, and `0x038F` packets.
pub struct WindowsBleScanner {
    watcher: Option<BluetoothLEAdvertisementWatcher>,
    token: Option<i64>,
}

impl WindowsBleScanner {
    /// Starts an active BLE advertisement watcher invoking `on_event` on matches.
    pub fn start(on_event: impl Fn(BleScanEvent) + Send + Sync + 'static) -> Result<Self, String> {
        let watcher = BluetoothLEAdvertisementWatcher::new()
            .map_err(|e| format!("创建 BLE 扫描器失败：{e}"))?;
        let _ = watcher.SetScanningMode(BluetoothLEScanningMode::Active);
        let callback = Arc::new(on_event);
        let handler = TypedEventHandler::<
            BluetoothLEAdvertisementWatcher,
            BluetoothLEAdvertisementReceivedEventArgs,
        >::new(move |_sender, args| {
            let Some(args) = args.as_ref() else {
                return Ok(());
            };
            let ble_addr = args.BluetoothAddress().unwrap_or(0);
            let rssi = args.RawSignalStrengthInDBm().unwrap_or(0);
            let Ok(adv) = args.Advertisement() else {
                return Ok(());
            };

            if let Ok(sections) = adv.DataSections() {
                let count = sections.Size().unwrap_or(0);
                for idx in 0..count {
                    let Ok(section) = sections.GetAt(idx) else {
                        continue;
                    };
                    if section.DataType().unwrap_or(0) != AD_TYPE_SERVICE_DATA_16 {
                        continue;
                    }
                    let Some(bytes) = section.Data().ok().and_then(|b| read_ibuffer(&b)) else {
                        continue;
                    };
                    if bytes.len() >= 2 && bytes[..2] == FC66_UUID_LE {
                        let body = &bytes[2..];
                        callback(BleScanEvent::Fc66 {
                            ble_addr,
                            rssi,
                            advert: parse_fc66_relaxed(body),
                            raw_hex: hex_preview(body, 28),
                        });
                    } else if bytes.len() >= 2 && bytes[..2] == FCC0_UUID_LE {
                        let body = &bytes[2..];
                        callback(BleScanEvent::Fcc0ServiceData {
                            ble_addr,
                            rssi,
                            raw_hex: hex_preview(body, 28),
                        });
                    }
                }
            }

            if let Ok(uuids) = adv.ServiceUuids() {
                let count = uuids.Size().unwrap_or(0);
                for idx in 0..count {
                    if let Ok(uuid) = uuids.GetAt(idx)
                        && (uuid == GUID_FCC0_SERVICE_FULL
                            || uuid == GUID_FCC0_SERVICE_SHORT
                            || uuid == GUID_FC66_SERVICE)
                    {
                        callback(BleScanEvent::ServiceUuid {
                            ble_addr,
                            rssi,
                            uuid,
                        });
                    }
                }
            }

            if let Ok(mfg_list) = adv.ManufacturerData() {
                let count = mfg_list.Size().unwrap_or(0);
                for idx in 0..count {
                    let Ok(mfg) = mfg_list.GetAt(idx) else {
                        continue;
                    };
                    if mfg.CompanyId().unwrap_or(0) == XIAOMI_BLE_COMPANY_ID
                        && let Some(bytes) = mfg.Data().ok().and_then(|b| read_ibuffer(&b))
                    {
                        callback(BleScanEvent::XiaomiManufacturer {
                            ble_addr,
                            rssi,
                            parsed: parse_xiaomi_mfg(&bytes),
                            raw_hex: hex_preview(&bytes, 28),
                        });
                    }
                }
            }
            Ok(())
        });

        let token = watcher
            .Received(&handler)
            .map_err(|e| format!("注册 BLE 扫描回调失败：{e}"))?;
        watcher
            .Start()
            .map_err(|e| format!("启动 BLE 扫描器失败：{e}"))?;
        Ok(Self {
            watcher: Some(watcher),
            token: Some(token),
        })
    }

    /// Stops scanning and detaches the event callback.
    pub fn stop(&mut self) {
        if let Some(watcher) = self.watcher.take() {
            if let Some(token) = self.token.take() {
                let _ = watcher.RemoveReceived(token);
            }
            let _ = watcher.Stop();
        }
    }
}

impl Drop for WindowsBleScanner {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Pairing-free `0xFCC0` GATT Server paired with an optional `0xFC66` Service Data advertiser.
pub struct WindowsBleGattServer {
    fcc0_provider: Option<GattServiceProvider>,
    fcc0_status_token: Option<i64>,
    fc66_provider: Option<GattServiceProvider>,
    fc66_status_token: Option<i64>,
    notify_char: Option<GattLocalCharacteristic>,
    sub_token: Option<i64>,
    write_char: Option<GattLocalCharacteristic>,
    write_token: Option<i64>,
    framing: Arc<Mutex<BleLinkFraming>>,
    /// Human-readable status of the optional `0xFC66` advertiser.
    pub fc66_status: String,
    /// Human-readable status of the `0xFCC0` GATT server advertiser.
    pub fcc0_status: String,
}

impl WindowsBleGattServer {
    /// Publishes the `0xFCC0` GATT control service (`0000fcc0-0000-1000-8000-00805f9b34fb`,
    /// Plain / pairing-free) and best-effort `0xFC66` Service Data advertisement.
    #[allow(clippy::too_many_lines)]
    pub fn start(advert: &BleAdvertInfo) -> Result<Self, String> {
        let fcc0_result = GattServiceProvider::CreateAsync(GUID_FCC0_SERVICE_SHORT)
            .map_err(|e| format!("创建 0xFCC0 GattServiceProvider 失败：{e}"))?
            .join()
            .map_err(|e| format!("等待 0xFCC0 GattServiceProvider 失败：{e}"))?;
        let fcc0_err = fcc0_result
            .Error()
            .map_err(|e| format!("读取 0xFCC0 建服状态失败：{e}"))?;
        if fcc0_err != BluetoothError::Success {
            return Err(format!("0xFCC0 GattServiceProvider 创建失败：{fcc0_err:?}"));
        }
        let fcc0_provider = fcc0_result
            .ServiceProvider()
            .map_err(|e| format!("获取 0xFCC0 ServiceProvider 失败：{e}"))?;
        let service = fcc0_provider
            .Service()
            .map_err(|e| format!("获取 0xFCC0 GattLocalService 失败：{e}"))?;

        // `00000001-...`: Client writes here / Server reads here (`Write | WriteWithoutResponse`, `Plain`).
        let write_params = GattLocalCharacteristicParameters::new()
            .map_err(|e| format!("创建 Write (0001) 特征参数失败：{e}"))?;
        write_params
            .SetCharacteristicProperties(
                GattCharacteristicProperties::Write
                    | GattCharacteristicProperties::WriteWithoutResponse,
            )
            .map_err(|e| format!("设置 Write (0001) 特征属性失败：{e}"))?;
        write_params
            .SetWriteProtectionLevel(GattProtectionLevel::Plain)
            .map_err(|e| format!("设置 Write (0001) 特征免配对失败：{e}"))?;

        let write_char = service
            .CreateCharacteristicAsync(GUID_FCC0_CHAR_CLIENT_WRITE, &write_params)
            .map_err(|e| format!("创建 Write (0001) 特征失败：{e}"))?
            .join()
            .map_err(|e| format!("等待 Write (0001) 特征创建失败：{e}"))?
            .Characteristic()
            .map_err(|e| format!("获取 Write (0001) 特征失败：{e}"))?;

        let framing = Arc::new(Mutex::new(BleLinkFraming::new()));
        let framing_rx = Arc::clone(&framing);
        let write_handler =
            TypedEventHandler::<GattLocalCharacteristic, GattWriteRequestedEventArgs>::new(
                move |_sender, args| {
                    if let Some(args) = args.as_ref()
                        && let Ok(deferral) = args.GetDeferral()
                    {
                        if let Ok(req) = args.GetRequestAsync().and_then(|op| op.join()) {
                            let peer_hint = args
                                .Session()
                                .and_then(|s| s.DeviceId())
                                .and_then(|id| id.Id())
                                .map_or_else(|_| "unknown".to_owned(), |s| s.to_string_lossy());
                            if let Some(bytes) = req.Value().ok().and_then(|b| read_ibuffer(&b)) {
                                println!(
                                    "[ble-server] 收到 Write ({}B) from={peer_hint} hex={}",
                                    bytes.len(),
                                    hex_preview(&bytes, 24)
                                );
                                match decode_ble_packet(&bytes) {
                                    Ok((hdr, _)) => {
                                        println!(
                                            "[ble-server] 0x55AA 头: seq={} idx={} first={} last={} crc={}",
                                            hdr.seq, hdr.index, hdr.first, hdr.last, hdr.has_crc
                                        );
                                    }
                                    Err(err) => {
                                        println!("[ble-server] 非标准 0x55AA 帧: {err}");
                                    }
                                }
                                if let Ok(mut rx) = framing_rx.lock() {
                                    match rx.push_frame(&bytes) {
                                        Ok(Some(msg)) => println!(
                                            "[ble-server] 重组完成: {}",
                                            summarize_payload(&msg)
                                        ),
                                        Ok(None) => {}
                                        Err(err) => println!("[ble-server] 分片重组错误: {err}"),
                                    }
                                }
                            }
                            if req.Option().ok() == Some(GattWriteOption::WriteWithResponse) {
                                let _ = req.Respond();
                            }
                        }
                        let _ = deferral.Complete();
                    }
                    Ok(())
                },
            );
        let write_token = write_char.WriteRequested(&write_handler).ok();

        // `00000002-...`: Server notifies here / Client subscribes CCCD `0x2902` (`Notify`, `Plain`).
        let notify_params = GattLocalCharacteristicParameters::new()
            .map_err(|e| format!("创建 Notify (0002) 特征参数失败：{e}"))?;
        notify_params
            .SetCharacteristicProperties(GattCharacteristicProperties::Notify)
            .map_err(|e| format!("设置 Notify (0002) 特征属性失败：{e}"))?;
        notify_params
            .SetReadProtectionLevel(GattProtectionLevel::Plain)
            .map_err(|e| format!("设置 Notify (0002) 读免配对失败：{e}"))?;
        notify_params
            .SetWriteProtectionLevel(GattProtectionLevel::Plain)
            .map_err(|e| format!("设置 Notify (0002) 写免配对失败：{e}"))?;

        let notify_char = service
            .CreateCharacteristicAsync(GUID_FCC0_CHAR_SERVER_NOTIFY, &notify_params)
            .map_err(|e| format!("创建 Notify (0002) 特征失败：{e}"))?
            .join()
            .map_err(|e| format!("等待 Notify (0002) 特征创建失败：{e}"))?
            .Characteristic()
            .map_err(|e| format!("获取 Notify (0002) 特征失败：{e}"))?;

        let sub_handler =
            TypedEventHandler::<GattLocalCharacteristic, windows::core::IInspectable>::new(
                move |sender, _| {
                    if let Some(ch) = sender.as_ref()
                        && let Ok(clients) = ch.SubscribedClients()
                    {
                        let count = clients.Size().unwrap_or(0);
                        let mut mtus = Vec::new();
                        for idx in 0..count {
                            if let Ok(client) = clients.GetAt(idx)
                                && let Ok(session) = client.Session()
                            {
                                mtus.push(session.MaxPduSize().unwrap_or(23));
                            }
                        }
                        println!("[ble-server] 订阅客户端数={count}, ATT MTU={mtus:?}");
                    }
                    Ok(())
                },
            );
        let sub_token = notify_char.SubscribedClientsChanged(&sub_handler).ok();

        let fcc0_status_handler = TypedEventHandler::<
            GattServiceProvider,
            GattServiceProviderAdvertisementStatusChangedEventArgs,
        >::new(move |_sender, args| {
            if let Some(args) = args.as_ref() {
                let st = args.Status().map_or("Unknown", gatt_adv_status_label);
                let err = args.Error().ok();
                println!("[ble-server] 0xFCC0 广播状态变化: {st} (error={err:?})");
            }
            Ok(())
        });
        let fcc0_status_token = fcc0_provider
            .AdvertisementStatusChanged(&fcc0_status_handler)
            .ok();

        let fcc0_adv_params = GattServiceProviderAdvertisingParameters::new()
            .map_err(|e| format!("创建 0xFCC0 广播参数失败：{e}"))?;
        fcc0_adv_params
            .SetIsDiscoverable(true)
            .map_err(|e| format!("设置 0xFCC0 IsDiscoverable 失败：{e}"))?;
        fcc0_adv_params
            .SetIsConnectable(true)
            .map_err(|e| format!("设置 0xFCC0 IsConnectable 失败：{e}"))?;
        fcc0_provider
            .StartAdvertisingWithParameters(&fcc0_adv_params)
            .map_err(|e| format!("启动 0xFCC0 GATT 广播失败：{e}"))?;
        let fcc0_status = gatt_adv_status_label(wait_settled_adv_status(&fcc0_provider)).to_owned();

        // Optional `0xFC66` Service Data advertisement (best-effort; never blocks `0xFCC0`).
        let (beacon_provider, beacon_status_token, beacon_status) = start_fc66_service_data(advert);

        Ok(Self {
            fcc0_provider: Some(fcc0_provider),
            fcc0_status_token,
            fc66_provider: beacon_provider,
            fc66_status_token: beacon_status_token,
            notify_char: Some(notify_char),
            sub_token,
            write_char: Some(write_char),
            write_token,
            framing,
            fc66_status: beacon_status,
            fcc0_status,
        })
    }

    /// Sends a `0x55AA`-framed payload to all subscribed clients over `GUID_FCC0_CHAR_SERVER_NOTIFY` (`0002`).
    #[allow(dead_code)]
    pub fn notify_frame(&self, payload: &[u8]) -> Result<usize, String> {
        let notify_char = self
            .notify_char
            .as_ref()
            .ok_or_else(|| "Notify (0002) 特征未就绪".to_owned())?;
        let mut att_payload = 20_usize;
        if let Ok(clients) = notify_char.SubscribedClients()
            && clients.Size().unwrap_or(0) > 0
            && let Ok(first) = clients.GetAt(0)
            && let Ok(session) = first.Session()
        {
            let pdu = usize::from(session.MaxPduSize().unwrap_or(23));
            att_payload = pdu.saturating_sub(3).max(20);
        }
        let frames = self
            .framing
            .lock()
            .map_err(|_| "BLE 帧状态锁已损坏".to_owned())?
            .segment(payload, att_payload)
            .map_err(|e| format!("分片失败：{e}"))?;
        let count = frames.len();
        for frame in frames {
            let buf = bytes_to_ibuffer(&frame)?;
            let _ = notify_char
                .NotifyValueAsync(&buf)
                .map_err(|e| format!("NotifyValueAsync 失败：{e}"))?
                .join()
                .map_err(|e| format!("等待 NotifyValueAsync 失败：{e}"))?;
        }
        Ok(count)
    }

    /// Stops both GATT service providers and removes event listeners.
    pub fn stop(&mut self) {
        if let Some(ch) = self.write_char.take()
            && let Some(tok) = self.write_token.take()
        {
            let _ = ch.RemoveWriteRequested(tok);
        }
        if let Some(ch) = self.notify_char.take()
            && let Some(tok) = self.sub_token.take()
        {
            let _ = ch.RemoveSubscribedClientsChanged(tok);
        }
        if let Some(p) = self.fc66_provider.take() {
            if let Some(tok) = self.fc66_status_token.take() {
                let _ = p.RemoveAdvertisementStatusChanged(tok);
            }
            let _ = p.StopAdvertising();
        }
        if let Some(p) = self.fcc0_provider.take() {
            if let Some(tok) = self.fcc0_status_token.take() {
                let _ = p.RemoveAdvertisementStatusChanged(tok);
            }
            let _ = p.StopAdvertising();
        }
    }
}

impl Drop for WindowsBleGattServer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Attempts to advertise the compact `0xFC66` payload (18B offline, 24B online) via `GattServiceProvider`.
fn start_fc66_service_data(
    advert: &BleAdvertInfo,
) -> (Option<GattServiceProvider>, Option<i64>, String) {
    let Some(payload) = encode_fc66_wire(advert) else {
        return (
            None,
            None,
            "编码 0xFC66 载荷失败（检查 did/uid_hash）".to_owned(),
        );
    };
    let payload_len = payload.len();
    let buf = match bytes_to_ibuffer(&payload) {
        Ok(b) => b,
        Err(err) => return (None, None, err),
    };
    let result = match GattServiceProvider::CreateAsync(GUID_FC66_SERVICE).and_then(|op| op.join())
    {
        Ok(r) => r,
        Err(e) => return (None, None, format!("创建 0xFC66 服务提供者失败：{e}")),
    };
    if let Ok(err) = result.Error()
        && err != BluetoothError::Success
    {
        return (None, None, format!("0xFC66 服务创建返回：{err:?}"));
    }
    let Ok(provider) = result.ServiceProvider() else {
        return (None, None, "获取 0xFC66 ServiceProvider 失败".to_owned());
    };
    let status_handler = TypedEventHandler::<
        GattServiceProvider,
        GattServiceProviderAdvertisementStatusChangedEventArgs,
    >::new(move |_sender, args| {
        if let Some(args) = args.as_ref() {
            let st = args.Status().map_or("Unknown", gatt_adv_status_label);
            let err = args.Error().ok();
            println!("[ble-server] 0xFC66 广播状态变化: {st} (error={err:?})");
        }
        Ok(())
    });
    let tok = provider.AdvertisementStatusChanged(&status_handler).ok();

    for discoverable in [true, false] {
        let Ok(params) = GattServiceProviderAdvertisingParameters::new() else {
            return (Some(provider), tok, "创建 0xFC66 广播参数失败".to_owned());
        };
        let _ = params.SetIsDiscoverable(discoverable);
        let _ = params.SetIsConnectable(true);
        if let Err(err) = params.SetServiceData(&buf) {
            return (
                Some(provider),
                tok,
                format!("当前蓝牙驱动不支持 SetServiceData：{err}"),
            );
        }
        match provider.StartAdvertisingWithParameters(&params) {
            Ok(()) => {
                let st = gatt_adv_status_label(wait_settled_adv_status(&provider));
                return (
                    Some(provider),
                    tok,
                    format!("{st} ({payload_len}B, discoverable={discoverable})"),
                );
            }
            Err(err) if !discoverable => {
                return (
                    Some(provider),
                    tok,
                    format!("启动 0xFC66 ServiceData 广播失败：{err}"),
                );
            }
            Err(err) => {
                println!(
                    "[ble-server] 0xFC66 (discoverable=true) 启动失败（{err}），重试 discoverable=false..."
                );
            }
        }
    }
    (Some(provider), tok, "未能启动 0xFC66 广播".to_owned())
}

/// Formats a connection status enum for diagnostic output.
fn conn_status_label(device: &BluetoothLEDevice) -> &'static str {
    device.ConnectionStatus().map_or("Unknown", |s| {
        if s == BluetoothConnectionStatus::Connected {
            "Connected"
        } else {
            "Disconnected"
        }
    })
}

/// Writes a `0x55AA`-framed payload over `write_char`, falling back from
/// `WriteWithoutResponse` to `WriteWithResponse` when needed.
fn write_framed_payload(
    write_char: &windows::Devices::Bluetooth::GenericAttributeProfile::GattCharacteristic,
    framing: &Arc<Mutex<BleLinkFraming>>,
    label: &str,
    wire: &[u8],
    mtu: u16,
) -> Result<(), String> {
    let att_cap = usize::from(mtu).saturating_sub(3).max(20);
    let frames = framing
        .lock()
        .map_err(|_| "BLE 帧状态锁已损坏".to_owned())?
        .segment(wire, att_cap)
        .map_err(|e| format!("分片失败：{e}"))?;
    println!(
        "[ble-client] 发送 {label} ({}B, {} 个 0x55AA 分片, att_cap={att_cap})...",
        wire.len(),
        frames.len()
    );
    for frame in frames {
        println!(
            "[ble-client] TX ({}B) hex={}",
            frame.len(),
            hex_preview(&frame, 96)
        );
        let buf = bytes_to_ibuffer(&frame)?;
        let mut status = write_char
            .WriteValueWithOptionAsync(&buf, GattWriteOption::WriteWithoutResponse)
            .map_err(|e| format!("WriteWithoutResponse 失败：{e}"))?
            .join()
            .map_err(|e| format!("等待 WriteWithoutResponse 失败：{e}"))?;
        if status != GattCommunicationStatus::Success {
            status = write_char
                .WriteValueWithOptionAsync(&buf, GattWriteOption::WriteWithResponse)
                .map_err(|e| format!("WriteWithResponse 回退失败：{e}"))?
                .join()
                .map_err(|e| format!("等待 WriteWithResponse 失败：{e}"))?;
        }
        println!("[ble-client] Write {label} 状态: {status:?}");
    }
    Ok(())
}

/// Runs an outbound `0xFCC0` GATT client probe against `ble_addr`.
#[allow(clippy::too_many_lines)]
pub fn probe_ble_gatt_client(
    ble_addr: u64,
    opts: &BleProbeOptions,
    advert: &BleAdvertInfo,
    local_p2p_mac: &str,
) -> Result<(), String> {
    let timeout = Duration::from_secs(opts.seconds);
    let addr_str = format_ble_address(ble_addr);
    println!("[ble-client] 正在连接 {addr_str} ...");
    let device = BluetoothLEDevice::FromBluetoothAddressAsync(ble_addr)
        .map_err(|e| format!("FromBluetoothAddressAsync 失败：{e}"))?
        .join()
        .map_err(|e| format!("连接 BLE 设备 {addr_str} 失败：{e}"))?;
    let name = device
        .Name()
        .map_or_else(|_| "<unnamed>".to_owned(), |s| s.to_string_lossy());
    println!(
        "[ble-client] 目标设备: {name} ({addr_str}), status={}",
        conn_status_label(&device)
    );

    let session = device
        .BluetoothDeviceId()
        .ok()
        .and_then(|id| GattSession::FromDeviceIdAsync(&id).ok())
        .and_then(|op| op.join().ok());
    if let Some(sess) = &session {
        let _ = sess.SetMaintainConnection(true);
    }
    let initial_mtu = session
        .as_ref()
        .and_then(|s| s.MaxPduSize().ok())
        .unwrap_or(23);
    println!("[ble-client] 建连前 ATT MTU (MaxPduSize) = {initial_mtu}");

    // Try live HyperOS short `0xFCC0` UUID first, then full `0xFCC0`, bypassing stale OS cache.
    let mut target_service = None;
    for guid in [GUID_FCC0_SERVICE_SHORT, GUID_FCC0_SERVICE_FULL] {
        let svc_res = device
            .GetGattServicesForUuidWithCacheModeAsync(guid, BluetoothCacheMode::Uncached)
            .or_else(|_| device.GetGattServicesForUuidAsync(guid))
            .and_then(|op| op.join());
        if let Ok(res) = svc_res
            && let Ok(services) = res.Services()
            && services.Size().unwrap_or(0) > 0
            && let Ok(svc) = services.GetAt(0)
        {
            println!(
                "[ble-client] 找到目标服务: {guid:?}, status={}",
                conn_status_label(&device)
            );
            target_service = Some(svc);
            break;
        }
    }

    let Some(service) = target_service else {
        println!("[ble-client] 未直接匹配 0xFCC0 服务，正在枚举对端全部 GATT 服务：");
        if let Ok(all) = device.GetGattServicesAsync().and_then(|op| op.join())
            && let Ok(services) = all.Services()
        {
            let count = services.Size().unwrap_or(0);
            for idx in 0..count {
                if let Ok(svc) = services.GetAt(idx) {
                    println!("  - {:?}", svc.Uuid().ok());
                }
            }
        }
        if let Some(sess) = session {
            let _ = sess.SetMaintainConnection(false);
            let _ = sess.Close();
        }
        let _ = device.Close();
        return Err(format!("对端 {addr_str} 未暴露 0xFCC0 GATT 服务"));
    };

    let chars_res = service
        .GetCharacteristicsWithCacheModeAsync(BluetoothCacheMode::Uncached)
        .or_else(|_| service.GetCharacteristicsAsync())
        .map_err(|e| format!("枚举 GATT 特征失败：{e}"))?
        .join()
        .map_err(|e| format!("等待 GATT 特征失败：{e}"))?;
    let chars = chars_res
        .Characteristics()
        .map_err(|e| format!("读取特征列表失败：{e}"))?;
    let mut notify_char = None;
    let mut notify_uses_indicate = false;
    let mut write_char = None;
    for idx in 0..chars.Size().unwrap_or(0) {
        if let Ok(ch) = chars.GetAt(idx) {
            let uuid = ch.Uuid().ok();
            let props = ch
                .CharacteristicProperties()
                .unwrap_or(GattCharacteristicProperties::None);
            let prot = ch.ProtectionLevel().ok();
            println!("  - 特征: {uuid:?} props={props:?} prot={prot:?}");
            let has_notify = (props & GattCharacteristicProperties::Notify)
                != GattCharacteristicProperties::None;
            let has_indicate = (props & GattCharacteristicProperties::Indicate)
                != GattCharacteristicProperties::None;
            let has_write = (props
                & (GattCharacteristicProperties::Write
                    | GattCharacteristicProperties::WriteWithoutResponse))
                != GattCharacteristicProperties::None;
            if uuid == Some(GUID_FCC0_CHAR_SERVER_NOTIFY)
                || (notify_char.is_none() && (has_notify || has_indicate))
            {
                notify_char = Some(ch.clone());
                notify_uses_indicate = !has_notify && has_indicate;
            }
            if uuid == Some(GUID_FCC0_CHAR_CLIENT_WRITE) || (write_char.is_none() && has_write) {
                write_char = Some(ch);
            }
        }
    }

    let framing = Arc::new(Mutex::new(BleLinkFraming::with_crc(!opts.no_crc)));
    let mut notify_token = None;
    if let Some(nc) = &notify_char {
        let framing_rx = Arc::clone(&framing);
        let handler = TypedEventHandler::<
            windows::Devices::Bluetooth::GenericAttributeProfile::GattCharacteristic,
            GattValueChangedEventArgs,
        >::new(move |_sender, args| {
            if let Some(args) = args.as_ref()
                && let Some(bytes) = args
                    .CharacteristicValue()
                    .ok()
                    .and_then(|b| read_ibuffer(&b))
            {
                println!(
                    "[ble-client] 收到 Notify ({}B) hex={}",
                    bytes.len(),
                    hex_preview(&bytes, 96)
                );
                match decode_ble_packet(&bytes) {
                    Ok((hdr, _)) => {
                        println!(
                            "[ble-client] 0x55AA 头: seq={} idx={} first={} last={} crc={} sub={} type={}",
                            hdr.seq,
                            hdr.index,
                            hdr.first,
                            hdr.last,
                            hdr.has_crc,
                            hdr.sub_type,
                            hdr.packet_type
                        );
                    }
                    Err(err) => println!("[ble-client] 非标准 0x55AA 帧: {err}"),
                }
                if let Ok(mut rx) = framing_rx.lock() {
                    match rx.push_frame(&bytes) {
                        Ok(Some(msg)) => {
                            println!("[ble-client] 重组完成: {}", summarize_payload(&msg));
                        }
                        Ok(None) => {}
                        Err(err) => println!("[ble-client] 分片重组错误: {err}"),
                    }
                }
            }
            Ok(())
        });
        notify_token = nc.ValueChanged(&handler).ok();
        let cccd = if notify_uses_indicate {
            GattClientCharacteristicConfigurationDescriptorValue::Indicate
        } else {
            GattClientCharacteristicConfigurationDescriptorValue::Notify
        };
        let sub_status = nc
            .WriteClientCharacteristicConfigurationDescriptorAsync(cccd)
            .map_err(|e| format!("订阅 Notify/Indicate 失败：{e}"))?
            .join()
            .map_err(|e| format!("等待订阅 Notify/Indicate 失败：{e}"))?;
        println!("[ble-client] 订阅 0002 Notify/Indicate CCCD 结果: {sub_status:?}");
    } else {
        println!("[ble-client] 警告：未找到 Notify 特征 ({GUID_FCC0_CHAR_SERVER_NOTIFY:?})");
    }

    let mtu = session
        .as_ref()
        .and_then(|s| s.MaxPduSize().ok())
        .unwrap_or(23);
    println!(
        "[ble-client] 订阅后状态: status={}, ATT MTU (MaxPduSize) = {mtu}, crc={}",
        conn_status_label(&device),
        !opts.no_crc
    );

    if opts.send_hello || opts.send_query {
        let wc = write_char
            .as_ref()
            .ok_or_else(|| format!("未找到 Write 特征 ({GUID_FCC0_CHAR_CLIENT_WRITE:?})"))?;
        if opts.send_hello {
            let hello = crate::build_initiator_hello(
                &advert.did,
                "MiConnectLite",
                &advert.uid_hash_hex,
                advert.device_type,
            );
            let wire = hello.to_bytes();
            write_framed_payload(wc, &framing, "Hello", &wire, mtu)?;
        }
        if opts.send_query {
            let query = LinkUpgradeFrame::ServerQuery(ServerQueryFrame {
                client_config: Some(ConnectMediumClientConfig {
                    medium_type: MEDIUM_P2P,
                    client_flags: 0,
                    capability_flags: 0,
                    p2p_mac_address: local_p2p_mac.to_owned(),
                    wlan_info: String::new(),
                }),
                can_be_server: true,
                can_be_client: false,
                flags: 0,
                query_p2p_role_pair: None,
            });
            let wire = query.encode();
            write_framed_payload(wc, &framing, "ServerQuery", &wire, mtu)?;
        }
    }

    let stop = Arc::new(AtomicBool::new(false));
    let _ = signal_hook::flag::register(signal_hook::consts::SIGINT, Arc::clone(&stop));
    println!(
        "[ble-client] 保持连接监听 {}s（按 Ctrl-C 提前结束）...",
        timeout.as_secs()
    );
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline && !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(200));
    }

    if let Some(nc) = &notify_char {
        if let Some(tok) = notify_token {
            let _ = nc.RemoveValueChanged(tok);
        }
        let _ = nc
            .WriteClientCharacteristicConfigurationDescriptorAsync(
                GattClientCharacteristicConfigurationDescriptorValue::None,
            )
            .and_then(|op| op.join());
    }
    let _ = service.Close();
    if let Some(sess) = session {
        let _ = sess.SetMaintainConnection(false);
        let _ = sess.Close();
    }
    let _ = device.Close();
    println!("[ble-client] 已断开并清理。");
    Ok(())
}

/// Checks whether a candidate `uid_hash_hex` matches the local account hash.
fn is_same_account(candidate_hex: &str, local_uid_hash: &str) -> bool {
    !local_uid_hash.is_empty()
        && local_uid_hash != "0000"
        && candidate_hex.eq_ignore_ascii_case(local_uid_hash)
}

/// Formats one BLE scan event for console output with same-account highlighting.
fn format_scan_event(ev: &BleScanEvent, local_uid_hash: &str) -> (String, String, Option<String>) {
    match ev {
        BleScanEvent::Fc66 {
            ble_addr,
            rssi,
            advert,
            raw_hex,
        } => {
            let addr = format_ble_address(*ble_addr);
            let mut matched = None;
            let detail = advert.as_ref().map_or_else(
                || format!("raw={raw_hex}"),
                |a| {
                    let tag = if is_same_account(&a.uid_hash_hex, local_uid_hash) {
                        matched = Some(format!("FC66 did={} uid_hash={}", a.did, a.uid_hash_hex));
                        " [同账号匹配!]"
                    } else if local_uid_hash == "0000" {
                        matched = Some(format!("FC66 did={}", a.did));
                        ""
                    } else {
                        ""
                    };
                    format!(
                        "did={} uid_hash={} type={} ip={:?} port={:?}{tag}",
                        a.did, a.uid_hash_hex, a.device_type, a.ip, a.port
                    )
                },
            );
            (
                format!("fc66:{addr}"),
                format!("[ble-scan] FC66 addr={addr} rssi={rssi}dBm {detail}"),
                matched,
            )
        }
        BleScanEvent::Fcc0ServiceData {
            ble_addr,
            rssi,
            raw_hex,
        } => {
            let addr = format_ble_address(*ble_addr);
            (
                format!("fcc0d:{addr}"),
                format!("[ble-scan] FCC0-Data addr={addr} rssi={rssi}dBm raw={raw_hex}"),
                None,
            )
        }
        BleScanEvent::ServiceUuid {
            ble_addr,
            rssi,
            uuid,
        } => {
            let addr = format_ble_address(*ble_addr);
            (
                format!("uuid:{addr}:{uuid:?}"),
                format!("[ble-scan] ServiceUUID addr={addr} rssi={rssi}dBm uuid={uuid:?}"),
                None,
            )
        }
        BleScanEvent::XiaomiManufacturer {
            ble_addr,
            rssi,
            parsed,
            raw_hex,
        } => {
            let addr = format_ble_address(*ble_addr);
            let mut matched = None;
            let line = match parsed {
                XiaomiMfgAdvert::LyraDiscovery {
                    flags_token,
                    ip,
                    port,
                    device_name,
                    ..
                } => format!(
                    "[ble-scan] Xiaomi(0x038F/0x13) addr={addr} rssi={rssi}dBm name={device_name:?} ip={ip:?} port={port:?} token={}",
                    hex_preview(flags_token, 4)
                ),
                XiaomiMfgAdvert::AccountBeacon {
                    uid_hash_hex,
                    device_type,
                    ..
                } => {
                    let tag = if is_same_account(uid_hash_hex, local_uid_hash) {
                        matched = Some(format!(
                            "0x038F AccountBeacon uid_hash={uid_hash_hex} type={device_type}"
                        ));
                        " [同账号匹配!]"
                    } else {
                        ""
                    };
                    format!(
                        "[ble-scan] Xiaomi(0x038F/0x1E) addr={addr} rssi={rssi}dBm uid_hash={uid_hash_hex} type={device_type}{tag}"
                    )
                }
                XiaomiMfgAdvert::Unknown => {
                    format!("[ble-scan] Xiaomi(0x038F) addr={addr} rssi={rssi}dBm raw={raw_hex}")
                }
            };
            (format!("mfg:{addr}"), line, matched)
        }
    }
}

/// Runs the Stage 2 `mcl ble-probe` workflow on Windows.
#[allow(clippy::too_many_lines)]
pub fn run_probe(opts: &BleProbeOptions) -> Result<(), String> {
    let adapter = query_ble_adapter()?;
    println!("[ble-probe] 蓝牙适配器: {}", adapter.address_formatted);
    println!(
        "[ble-probe] 能力: LE={}, Peripheral(GATT Server)={}, Central(Scan/Client)={}, ExtAdv={}",
        adapter.low_energy_supported,
        adapter.peripheral_role_supported,
        adapter.central_role_supported,
        adapter.extended_advertising_supported
    );

    let advert = resolve_local_fc66_advert(opts);

    if opts.mode == BleProbeMode::Connect {
        let addr = opts
            .ble_addr
            .ok_or_else(|| "--mode connect 需要 --ble-addr".to_owned())?;
        return probe_ble_gatt_client(addr, opts, &advert, &adapter.address_formatted);
    }

    if opts.mode == BleProbeMode::AutoConnect {
        let scan_secs = opts.seconds.clamp(3, 12);
        println!(
            "[ble-auto] 正在扫描同账号设备 (uid_hash={})，最长 {scan_secs}s...",
            advert.uid_hash_hex
        );
        let found = Arc::new(Mutex::new(None::<(u64, i16, String)>));
        let found_cb = Arc::clone(&found);
        let local_uid = advert.uid_hash_hex.clone();
        let seen = Arc::new(Mutex::new(HashSet::<String>::new()));
        let seen_cb = Arc::clone(&seen);
        let mut sc = WindowsBleScanner::start(move |ev| {
            let (ble_addr, rssi) = match &ev {
                BleScanEvent::Fc66 { ble_addr, rssi, .. }
                | BleScanEvent::Fcc0ServiceData { ble_addr, rssi, .. }
                | BleScanEvent::ServiceUuid { ble_addr, rssi, .. }
                | BleScanEvent::XiaomiManufacturer { ble_addr, rssi, .. } => (*ble_addr, *rssi),
            };
            let (key, line, matched) = format_scan_event(&ev, &local_uid);
            if let Ok(mut guard) = seen_cb.lock()
                && guard.insert(key)
            {
                println!("{line}");
            }
            if let Some(reason) = matched
                && let Ok(mut slot) = found_cb.lock()
                && slot.is_none()
            {
                *slot = Some((ble_addr, rssi, reason));
            }
        })?;
        let stop = Arc::new(AtomicBool::new(false));
        let _ = signal_hook::flag::register(signal_hook::consts::SIGINT, Arc::clone(&stop));
        let deadline = Instant::now() + Duration::from_secs(scan_secs);
        let target = loop {
            if let Ok(slot) = found.lock()
                && let Some(hit) = slot.clone()
            {
                break Some(hit);
            }
            if Instant::now() >= deadline || stop.load(Ordering::Relaxed) {
                break None;
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        sc.stop();
        let Some((addr, rssi, reason)) = target else {
            return Err(format!(
                "在 {scan_secs}s 内未扫描到同账号设备 (uid_hash={})",
                advert.uid_hash_hex
            ));
        };
        println!(
            "[ble-auto] 已锁定目标 RPA={} rssi={rssi}dBm ({reason})，立即发起 0xFCC0 连接...",
            format_ble_address(addr)
        );
        return probe_ble_gatt_client(addr, opts, &advert, &adapter.address_formatted);
    }

    let mut server = None;
    if matches!(opts.mode, BleProbeMode::Both | BleProbeMode::Server) {
        println!(
            "[ble-probe] 启动 0xFCC0 GATT Server + 0xFC66 广播 (did={}, uid_hash={}, type={}, ip={:?}, port={:?})...",
            advert.did, advert.uid_hash_hex, advert.device_type, advert.ip, advert.port
        );
        if adapter.peripheral_role_supported {
            let srv = WindowsBleGattServer::start(&advert)?;
            println!("[ble-probe] 0xFCC0 GATT Server 状态: {}", srv.fcc0_status);
            println!("[ble-probe] 0xFC66 ServiceData 状态: {}", srv.fc66_status);
            server = Some(srv);
        } else {
            println!("[ble-probe] 警告：当前适配器不支持 Peripheral/GATT Server 角色，跳过建服。");
        }
    }

    let seen = Arc::new(Mutex::new(HashSet::<String>::new()));
    let mut scanner = None;
    if matches!(opts.mode, BleProbeMode::Both | BleProbeMode::Scan) {
        let seen_cb = Arc::clone(&seen);
        let local_uid = advert.uid_hash_hex.clone();
        let sc = WindowsBleScanner::start(move |ev| {
            let (key, line, _) = format_scan_event(&ev, &local_uid);
            if let Ok(mut guard) = seen_cb.lock()
                && guard.insert(key)
            {
                println!("{line}");
            }
        })?;
        println!("[ble-probe] 主动 BLE 扫描已启动（仅对每台设备去重打印首次匹配）。");
        scanner = Some(sc);
    }

    let stop = Arc::new(AtomicBool::new(false));
    let _ = signal_hook::flag::register(signal_hook::consts::SIGINT, Arc::clone(&stop));
    println!(
        "[ble-probe] 持续运行 {}s（按 Ctrl-C 提前结束并清理广播/扫描）...",
        opts.seconds
    );
    let deadline = Instant::now() + Duration::from_secs(opts.seconds);
    while Instant::now() < deadline && !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(250));
    }

    if let Some(mut sc) = scanner {
        sc.stop();
    }
    if let Some(mut srv) = server {
        srv.stop();
    }
    let total = seen.lock().map_or(0, |g| g.len());
    println!("[ble-probe] 已停止 BLE 广播与扫描（本次去重命中 {total} 条事件）。");
    Ok(())
}

// Keep unused reference silenced on structs stored for lifetime safety.
#[allow(dead_code)]
fn _keep_types(_: GattSubscribedClient) {}
