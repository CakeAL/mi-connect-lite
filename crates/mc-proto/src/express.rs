//! The express file-transfer service that rides on a lyra channel.
//!
//! Example transfer lifecycle sequence:
//!
//! ```text
//! [ECH30][MAIN]cch_id=30, svc_name=com.miui.mishare.connectivity:miLyraShareTransfer, dc_id=1A2B3C4D
//! [ECH30][HSHK]With server, ab=1
//! [ECH30][HSHK]cch_=<ip>:35995:8
//! [ECH30][SND][1]Begin, pkt_length=7869709, pkt_filename=DSC_1778_watermark.jpg
//! [ECH30][SND][1]OnEvent, STREAM_RCV_BEGIN, medium=128, mode=1
//! [ECH30][SND][1]OnEvent, STREAM_RCV_END, result=1
//! ```
//!
//! Observed structure:
//!
//! * a service name of the form `<app>:<service>`, where the app id differs by
//!   platform (`com.xiaomi.hyperConnect` on macOS,
//!   `com.miui.mishare.connectivity` on the phone) but the service segment is
//!   the same;
//! * a channel, identified locally by `cch_id` and remotely by `peer_cch_id`,
//!   keyed to a peer (`dc_id`, the peer's short device id);
//! * a data plane of up to eight parallel TCP connections (`data_conns=8`);
//! * packets typed `1` for control traffic and `2` for a file stream.

/// Short device id form of the peer a channel is bound to, used repeatedly in
/// log lines as `dc_id`.
pub const CHANNEL_PEER_FIELD: &str = "dc_id";

/// The service segment shared by the macOS and Android ends.
pub const FILE_TRANSFER_SERVICE: &str = "miLyraShareTransfer";

/// Official service name for phone cellular hotspot collaboration (`NetCollab`).
pub const LYRA_ACCOUNT_AP_SERVICE: &str = "com.xiaomi.bluetooth:LyraAccountApService";

/// `DistData` registry hash for `LyraAccountApService` observed in `lyra_dist_data_srv.dll`.
pub const LYRA_ACCOUNT_AP_DIST_HASH: &str = "50aa84a5425a7db9c28521fa90fbe8d1";

/// `DistData` service id for `LyraAccountApService` observed in `lyra_dist_data_srv.dll`.
pub const LYRA_ACCOUNT_AP_SERVICE_ID: u32 = 3;

/// Largest payload a lyra channel reports it can carry, from
/// `ClientChannelListener::OnChannelConfirm:68 channel_mtu:65280`.
pub const CHANNEL_MTU: u32 = 65_280;

/// Number of parallel TCP data connections the phone offers, from
/// `[HSHK]cch_=<ip>:<port>:8`.
pub const DEFAULT_DATA_CONNECTIONS: u8 = 8;

/// Application id a service name is prefixed with.
///
/// The id identifies the app that owns a channel, so the two ends use different
/// values for the same logical service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppId {
    /// `com.xiaomi.hyperConnect` — the macOS client.
    HyperConnect,
    /// `com.miui.mishare.connectivity` — the phone's share service.
    MiShareConnectivity,
    /// `pcmanager` — the Windows PC manager's file-transfer service id.
    PcManager,
    /// `com.xiaomi.bluetooth` — hosts `LyraAccountApService` for phone hotspot sharing.
    XiaomiBluetooth,
    /// An application id this build does not know.
    Other,
}

impl AppId {
    /// The identifier written on the wire.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HyperConnect => "com.xiaomi.hyperConnect",
            Self::MiShareConnectivity => "com.miui.mishare.connectivity",
            Self::PcManager => "pcmanager",
            Self::XiaomiBluetooth => "com.xiaomi.bluetooth",
            Self::Other => "",
        }
    }

    /// Classifies an application id observed on the wire.
    ///
    /// Named `classify` rather than `from_str` because it never fails; unknown
    /// ids map to [`AppId::Other`] instead of an error.
    #[must_use]
    pub fn classify(value: &str) -> Self {
        match value {
            "com.xiaomi.hyperConnect" => Self::HyperConnect,
            "com.miui.mishare.connectivity" => Self::MiShareConnectivity,
            "pcmanager" => Self::PcManager,
            "com.xiaomi.bluetooth" => Self::XiaomiBluetooth,
            _ => Self::Other,
        }
    }
}

/// A fully qualified lyra service name, `<app>:<service>`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ServiceName {
    app: AppId,
    service: String,
}

impl ServiceName {
    /// Builds a service name for a known application and a service segment.
    #[must_use]
    pub fn new(app: AppId, service: impl Into<String>) -> Self {
        Self {
            app,
            service: service.into(),
        }
    }

    /// Parses a `<app>:<service>` string.
    ///
    /// Returns [`None`] when there is no colon separating the two halves.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let (app, service) = text.split_once(':')?;
        if service.is_empty() {
            return None;
        }
        Some(Self {
            app: AppId::classify(app),
            service: service.to_owned(),
        })
    }

    /// The owning application.
    #[must_use]
    pub const fn app(&self) -> AppId {
        self.app
    }

    /// The service segment.
    #[must_use]
    pub fn service(&self) -> &str {
        &self.service
    }

    /// The wire form.
    #[must_use]
    pub fn to_wire(&self) -> String {
        format!("{}:{}", self.app.as_str(), self.service)
    }

    /// Whether this is the file-transfer service.
    #[must_use]
    pub fn is_file_transfer(&self) -> bool {
        self.service == FILE_TRANSFER_SERVICE
    }
}

/// The type of an express packet, from the `pkt_type` field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PacketType {
    /// Control traffic: handshakes, stream events, acknowledgements.
    Control,
    /// A file stream, which additionally carries a file name.
    Stream,
    /// A type this build does not classify.
    Other(u8),
}

impl PacketType {
    /// Classifies a raw `pkt_type`.
    #[must_use]
    pub const fn from_raw(raw: u8) -> Self {
        match raw {
            1 => Self::Control,
            2 => Self::Stream,
            other => Self::Other(other),
        }
    }

    /// The raw value.
    #[must_use]
    pub const fn to_raw(self) -> u8 {
        match self {
            Self::Control => 1,
            Self::Stream => 2,
            Self::Other(other) => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_both_platform_service_names() {
        let mac = ServiceName::parse("com.xiaomi.hyperConnect:miLyraShareTransfer").unwrap();
        assert_eq!(mac.app(), AppId::HyperConnect);
        assert_eq!(mac.service(), FILE_TRANSFER_SERVICE);
        assert!(mac.is_file_transfer());
        assert_eq!(mac.to_wire(), "com.xiaomi.hyperConnect:miLyraShareTransfer");

        let phone =
            ServiceName::parse("com.miui.mishare.connectivity:miLyraShareTransfer").unwrap();
        assert_eq!(phone.app(), AppId::MiShareConnectivity);
        assert!(phone.is_file_transfer());
        assert_eq!(
            phone.to_wire(),
            "com.miui.mishare.connectivity:miLyraShareTransfer"
        );

        // Phones addressing a Windows PC advertise the PC manager's app id.
        let pc = ServiceName::parse("pcmanager:miLyraShareTransfer").unwrap();
        assert_eq!(pc.app(), AppId::PcManager);
        assert!(pc.is_file_transfer());
        assert_eq!(pc.to_wire(), "pcmanager:miLyraShareTransfer");
    }

    #[test]
    fn unknown_app_still_keeps_the_service_segment() {
        let other = ServiceName::parse("com.example.thing:SomeService").unwrap();
        assert_eq!(other.app(), AppId::Other);
        assert_eq!(other.service(), "SomeService");
        assert!(!other.is_file_transfer());
    }

    #[test]
    fn rejects_names_without_a_colon_or_service() {
        assert!(ServiceName::parse("miLyraShareTransfer").is_none());
        assert!(ServiceName::parse("com.xiaomi.hyperConnect:").is_none());
    }

    #[test]
    fn packet_types_round_trip() {
        for raw in [1_u8, 2, 0, 3, 255] {
            assert_eq!(PacketType::from_raw(raw).to_raw(), raw);
        }
        assert_eq!(PacketType::from_raw(1), PacketType::Control);
        assert_eq!(PacketType::from_raw(2), PacketType::Stream);
    }

    #[test]
    fn channel_parameters_match_the_log() {
        assert_eq!(CHANNEL_MTU, 65_280);
        assert_eq!(DEFAULT_DATA_CONNECTIONS, 8);
    }
}
