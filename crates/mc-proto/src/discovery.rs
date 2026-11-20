//! Discovery naming shared by the lyra mDNS responder and browser.
//!
//! Everything here was read off the live vendor app's log, which prints the
//! registered service verbatim:
//!
//! ```text
//! lyra-mdns-core: register_service, service={ifname_vec=[en0, en5],
//!     instance=0F1E2D3C._lyra-mdns._udp.local, type=_lyra-mdns._udp.local,
//!     port=5353, hostname=0F1E2D3C.local, txt=[appdata_len=56], txt_cnt=1}
//! lyra-mdns: MdnsDiscovery::StartDiscovery:169
//!     params={service_name=_lyra-mdns._udp.local, frequency=2000}
//! ```
//!
//! Two details are worth calling out because they surprise:
//!
//! * The advertised **SRV port is 5353**, not a per-service port. The TCP port a
//!   peer is actually reachable on is carried inside the `appdata` TXT record.
//! * There is exactly **one TXT record**, keyed `appdata` (`txt_cnt=1`), whose
//!   value is binary rather than text. Two lengths have been observed: 56 and 64
//!   bytes.
//!
//! The internal layout of `appdata` is not decoded yet, so [`AppData`] keeps the
//! bytes opaque and only validates the lengths that have been seen.

/// Fully qualified mDNS service type used by lyra.
pub const SERVICE_TYPE: &str = "_lyra-mdns._udp.local";

/// Service type without the `local.` domain, as used when querying.
pub const SERVICE_TYPE_SHORT: &str = "_lyra-mdns._udp";

/// The single TXT record key lyra publishes.
pub const TXT_KEY_APPDATA: &str = "appdata";

/// Port advertised in the SRV record. See the module note: this is not the TCP
/// port peers connect to.
pub const ADVERTISED_PORT: u16 = 5353;

/// Discovery query interval the vendor stack uses by default, in milliseconds.
pub const DEFAULT_DISCOVERY_FREQUENCY_MS: u32 = 2000;

/// `appdata` payload length observed while the share sheet is idle.
pub const APPDATA_LEN_IDLE: usize = 56;

/// `appdata` payload length observed once a service is attached.
pub const APPDATA_LEN_SERVICE: usize = 64;

/// Errors produced while validating discovery values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AppDataError {
    /// The payload length is not one that has been observed in the wild.
    #[error("unexpected appdata length {0}; expected 56 or 64")]
    Length(usize),
}

/// The opaque `appdata` TXT payload.
///
/// Kept as raw bytes on purpose: the field layout is still unknown. Callers may
/// compare, forward or replay the bytes, but must not reinterpret them yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppData(Vec<u8>);

impl AppData {
    /// Wraps raw bytes, checking they match a length that has been observed.
    pub fn new(bytes: Vec<u8>) -> Result<Self, AppDataError> {
        match bytes.len() {
            APPDATA_LEN_IDLE | APPDATA_LEN_SERVICE => Ok(Self(bytes)),
            other => Err(AppDataError::Length(other)),
        }
    }

    /// Wraps raw bytes without validating the length.
    ///
    /// Used for responses from peers whose build may publish a different size.
    #[must_use]
    pub fn from_unchecked(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    /// The raw payload.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Length in bytes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the payload is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn naming_constants_match_the_vendor_log() {
        assert_eq!(SERVICE_TYPE, "_lyra-mdns._udp.local");
        assert_eq!(ADVERTISED_PORT, 5353);
        assert_eq!(TXT_KEY_APPDATA, "appdata");
    }

    #[test]
    fn observed_appdata_lengths_are_accepted() {
        assert!(AppData::new(vec![0; 56]).is_ok());
        assert!(AppData::new(vec![0; 64]).is_ok());
    }

    #[test]
    fn other_appdata_lengths_are_rejected() {
        assert_eq!(AppData::new(vec![0; 32]), Err(AppDataError::Length(32)));
        assert_eq!(AppData::new(Vec::new()), Err(AppDataError::Length(0)));
    }

    #[test]
    fn unchecked_wrapper_preserves_bytes() {
        let data = AppData::from_unchecked(vec![1, 2, 3]);
        assert_eq!(data.as_bytes(), &[1, 2, 3]);
        assert_eq!(data.len(), 3);
        assert!(!data.is_empty());
    }
}
