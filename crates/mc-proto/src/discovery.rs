//! Discovery metadata published by lyra over mDNS.
//!
//! Everything here was captured from the phone itself while its share sheet was
//! open. One response to `PTR _lyra-mdns._udp.local` contains:
//!
//! ```text
//! AN  PTR  _lyra-mdns._udp.local -> 1A2B3C4D._lyra-mdns._udp.local
//! AR  SRV  1A2B3C4D._lyra-mdns._udp.local -> 1A2B3C4D.local:5353
//! AR  TXT  1A2B3C4D._lyra-mdns._udp.local
//!       AppData=AkEBGis8TaGyAAjZP7dsAwEDGgoDAYwXAQEgIwAjApS4AglYaWFvbWkgOTk=
//!       MediumType=256
//!       CH=64
//!       DebugInfo={msg:hello, ifname:wlan0, v4:192.$)+.$.6, ...}
//!       TS=1795178817645
//! AR  A    1A2B3C4D.local -> 10.0.0.6
//! AR  AAAA 1A2B3C4D.local -> 2001:db8::1
//! ```
//!
//! Two details are worth calling out because they surprise:
//!
//! * The advertised **SRV port is 5353**, not a per-service port.
//! * The payload is **not one binary TXT blob**. It is five separate text keys,
//!   and the binary advert lives in `AppData` as base64.

/// Fully qualified mDNS service type used by lyra.
pub const SERVICE_TYPE: &str = "_lyra-mdns._udp.local";

/// Service type without the `local.` domain, as used when querying.
pub const SERVICE_TYPE_SHORT: &str = "_lyra-mdns._udp";

/// Port advertised in the SRV record. This is the mDNS port, not a TCP port.
pub const ADVERTISED_PORT: u16 = 5353;

/// Discovery query interval the vendor stack uses by default, in milliseconds.
pub const DEFAULT_DISCOVERY_FREQUENCY_MS: u32 = 2000;

/// TXT key carrying the base64-encoded [`Advert`].
pub const TXT_KEY_APP_DATA: &str = "AppData";

/// TXT key carrying the medium type; `256` was observed from the phone.
pub const TXT_KEY_MEDIUM_TYPE: &str = "MediumType";

/// TXT key carrying a capability hash; `64` was observed from the phone. The
/// meaning of the number is not yet known.
pub const TXT_KEY_CAPABILITY_HASH: &str = "CH";

/// TXT key carrying a human-readable debug string.
///
/// The addresses inside it are obfuscated by the sender, so they must not be
/// used for anything; the `A` record is the authoritative address.
pub const TXT_KEY_DEBUG_INFO: &str = "DebugInfo";

/// TXT key carrying the sender's timestamp in milliseconds.
pub const TXT_KEY_TIMESTAMP: &str = "TS";

/// Medium type the phone reported.
pub const MEDIUM_TYPE_OBSERVED: u32 = 256;

/// A decoded `AppData` advert.
///
/// The byte layout is only partly understood. What has been confirmed against
/// the same device's other records:
///
/// | offset | meaning | evidence |
/// | ------ | ------- | -------- |
/// | 3..7   | device id, big-endian | equals the mDNS instance label |
/// | 7..9   | account hash | equals the `uid_hash` in the vendor log |
///
/// The trailing bytes end in a length-prefixed model name. Everything else is
/// kept as raw bytes rather than guessed at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Advert {
    raw: Vec<u8>,
}

/// Where the device id sits inside the advert.
const ADVERT_DID_RANGE: std::ops::Range<usize> = 3..7;

/// Where the two-byte account hash sits inside the advert.
const ADVERT_ACCOUNT_HASH_RANGE: std::ops::Range<usize> = 7..9;

/// Longest model name the trailing-field heuristic will accept.
const MAX_MODEL_NAME: usize = 32;

/// Something that went wrong decoding an advert.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AdvertError {
    /// The payload was too short to contain the fields that are known.
    #[error("advert is {0} bytes, too short to decode")]
    TooShort(usize),
    /// The base64 text was not valid.
    #[error("advert is not valid base64")]
    Base64,
}

/// Offset of the link port inside an advert.
pub const LINK_PORT_OFFSET: usize = 0x16;

impl Advert {
    /// Wraps raw advert bytes.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, AdvertError> {
        if bytes.len() < ADVERT_ACCOUNT_HASH_RANGE.end {
            return Err(AdvertError::TooShort(bytes.len()));
        }
        Ok(Self { raw: bytes })
    }

    /// Decodes the base64 text found in the `AppData` TXT value.
    pub fn from_base64(text: &str) -> Result<Self, AdvertError> {
        use base64::Engine as _;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(text.trim())
            .map_err(|_| AdvertError::Base64)?;
        Self::from_bytes(bytes)
    }

    /// Builds a structurally valid advert for testing.
    ///
    /// The framing and the fields that are understood are filled in; every byte
    /// that has not been decoded is left zero. This is enough to exercise a
    /// browser, but **whether a real phone accepts it is unverified** — the
    /// undecoded bytes are almost certainly capability and service bits.
    #[must_use]
    pub fn synthetic(
        did: crate::did::DidShort,
        account_hash: [u8; 2],
        model: &str,
        link_port: u16,
    ) -> Self {
        let model = model.as_bytes();
        let model = &model[..model.len().min(MAX_MODEL_NAME)];
        let mut raw = vec![0_u8; ADVERT_ACCOUNT_HASH_RANGE.end];
        // Framing observed at the head of every captured advert.
        raw[0] = 0x02;
        raw[1] = 0x41;
        raw[2] = 0x01;
        raw[ADVERT_DID_RANGE].copy_from_slice(did.as_bytes());
        raw[ADVERT_ACCOUNT_HASH_RANGE].copy_from_slice(&account_hash);
        // Pad up to the link port so the advertised port lands at the offset the
        // captures put it at.
        raw.resize(LINK_PORT_OFFSET, 0);
        raw.extend_from_slice(&link_port.to_be_bytes());
        // Trailing length-prefixed model name, as observed.
        raw.push(0x02);
        raw.push(u8::try_from(model.len()).unwrap_or(0));
        raw.extend_from_slice(model);
        Self { raw }
    }

    /// Re-badges this advert for another device.
    ///
    /// The capability bytes cannot be synthesised yet, so the honest way to
    /// announce a different device is to start from an advert that a real peer
    /// accepted and replace only the fields that are understood: the device id,
    /// the account hash and the trailing model name.
    #[must_use]
    pub fn rebadge(&self, did: crate::did::DidShort, account_hash: [u8; 2], model: &str) -> Self {
        let model = model.as_bytes();
        let model = &model[..model.len().min(MAX_MODEL_NAME)];
        // Everything up to the old trailing model block is carried over; only the
        // understood fields are replaced.
        let keep = self.model_tail_start();
        let mut raw = self.raw[..keep].to_vec();
        raw[ADVERT_DID_RANGE].copy_from_slice(did.as_bytes());
        raw[ADVERT_ACCOUNT_HASH_RANGE].copy_from_slice(&account_hash);
        raw.push(0x02);
        // The length byte cannot exceed the model name limit.
        raw.push(u8::try_from(model.len()).unwrap_or(0));
        raw.extend_from_slice(model);
        Self { raw }
    }

    /// Where the trailing `0x02 <len> <model>` block starts, when present.
    fn model_tail_start(&self) -> usize {
        let Some(name) = self.model_name() else {
            return self.raw.len();
        };
        self.raw.len() - name.len() - 2
    }

    /// The raw bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.raw
    }

    /// Offset of the link port inside the advert.
    ///
    /// Confirmed against three separate captures: the two bytes here are 35863 in
    /// every one, and 35863 is the port the phone's lyra link was running on at the
    /// same time. The surrounding grammar is not fully decoded — these bytes sit
    /// inside a length-delimited field whose remaining content is unexplained — so
    /// this is exposed as a fixed offset with a length guard rather than parsed.
    ///
    /// It matters because the addresses the channels use are agreed inside the
    /// encrypted link; this port is the one piece of connection information the
    /// phone publishes in the clear.
    #[must_use]
    pub fn link_port(&self) -> Option<u16> {
        let start = LINK_PORT_OFFSET;
        let bytes = self.raw.get(start..start + 2)?;
        let port = u16::from_be_bytes([bytes[0], bytes[1]]);
        // Port 0 is not something a peer listens on; treat it as absent.
        (port != 0).then_some(port)
    }

    /// The device id carried in the advert.
    #[must_use]
    pub fn device_id(&self) -> crate::did::DidShort {
        let mut bytes = [0_u8; 4];
        bytes.copy_from_slice(&self.raw[ADVERT_DID_RANGE]);
        crate::did::DidShort::from_bytes(bytes)
    }

    /// The two-byte account hash: the same value the phone and this Mac share
    /// when both are signed in to one Xiaomi account.
    #[must_use]
    pub fn account_hash(&self) -> [u8; 2] {
        [
            self.raw[ADVERT_ACCOUNT_HASH_RANGE.start],
            self.raw[ADVERT_ACCOUNT_HASH_RANGE.end - 1],
        ]
    }

    /// The model name at the end of the advert, if the layout looks as expected.
    ///
    /// The name is stored as one length byte followed by that many ASCII bytes,
    /// immediately before the end of the payload.
    #[must_use]
    pub fn model_name(&self) -> Option<&str> {
        let end = self.raw.len();
        let mut start = end;
        while start > 0 {
            let byte = self.raw[start - 1];
            let printable = byte.is_ascii_graphic() || byte == b' ';
            if !printable || end - start >= MAX_MODEL_NAME {
                break;
            }
            start -= 1;
        }
        let run = &self.raw[start..end];
        if run.is_empty() || start == 0 {
            return None;
        }
        // The length byte precedes the run and must agree with its length.
        if usize::from(self.raw[start - 1]) != run.len() {
            return None;
        }
        std::str::from_utf8(run).ok()
    }
}

/// A complete set of TXT values published for one instance.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TxtRecord {
    /// The decoded `AppData` advert.
    pub advert: Option<Advert>,
    /// `MediumType`, when present.
    pub medium_type: Option<u32>,
    /// `CH`, when present.
    pub capability_hash: Option<u32>,
    /// `TS`, when present.
    pub timestamp_ms: Option<u64>,
    /// `DebugInfo`, when present.
    pub debug_info: Option<String>,
}

impl TxtRecord {
    /// Applies one `key=value` TXT entry.
    ///
    /// Unknown keys are ignored so that a newer peer does not break browsing.
    pub fn insert(&mut self, key: &str, value: &str) {
        match key {
            TXT_KEY_APP_DATA => {
                if let Ok(advert) = Advert::from_base64(value) {
                    self.advert = Some(advert);
                }
            }
            TXT_KEY_MEDIUM_TYPE => {
                if let Ok(parsed) = value.parse() {
                    self.medium_type = Some(parsed);
                }
            }
            TXT_KEY_CAPABILITY_HASH => {
                if let Ok(parsed) = value.parse() {
                    self.capability_hash = Some(parsed);
                }
            }
            TXT_KEY_TIMESTAMP => {
                if let Ok(parsed) = value.parse() {
                    self.timestamp_ms = Some(parsed);
                }
            }
            TXT_KEY_DEBUG_INFO => self.debug_info = Some(value.to_owned()),
            _ => {}
        }
    }

    /// The entries to publish, in a stable order.
    #[must_use]
    pub fn entries(&self) -> Vec<(String, String)> {
        let mut entries = Vec::new();
        if let Some(advert) = &self.advert {
            use base64::Engine as _;
            let encoded = base64::engine::general_purpose::STANDARD.encode(advert.as_bytes());
            entries.push((TXT_KEY_APP_DATA.to_owned(), encoded));
        }
        if let Some(medium_type) = self.medium_type {
            entries.push((TXT_KEY_MEDIUM_TYPE.to_owned(), medium_type.to_string()));
        }
        if let Some(capability_hash) = self.capability_hash {
            entries.push((
                TXT_KEY_CAPABILITY_HASH.to_owned(),
                capability_hash.to_string(),
            ));
        }
        if let Some(debug_info) = &self.debug_info {
            entries.push((TXT_KEY_DEBUG_INFO.to_owned(), debug_info.clone()));
        }
        if let Some(timestamp_ms) = self.timestamp_ms {
            entries.push((TXT_KEY_TIMESTAMP.to_owned(), timestamp_ms.to_string()));
        }
        entries
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Captured verbatim from the phone on this network.
    const SAMPLE_B64: &str = "AkEBGis8TaGyAAjZP7dsAwEDGgoDAYwXAQEgIwAjApS4AglYaWFvbWkgOTk=";

    #[test]
    fn the_captured_advert_carries_the_live_link_port() {
        // Three captures from different sessions all advertise 35863 here, and the
        // phone's link was running on exactly that port at the time.
        let advert = Advert::from_base64(SAMPLE_B64).expect("decodes");
        assert_eq!(advert.link_port(), Some(35_863));
    }

    #[test]
    fn a_short_advert_has_no_port() {
        // Exactly the bytes before the port field: nothing to read.
        let short = vec![0_u8; LINK_PORT_OFFSET];
        let advert = Advert::from_bytes(short).expect("long enough for the fixed fields");
        assert_eq!(advert.link_port(), None);
    }

    #[test]
    fn decodes_the_captured_advert() {
        let advert = Advert::from_base64(SAMPLE_B64).expect("decodes");
        assert_eq!(advert.as_bytes().len(), 44);
        assert_eq!(
            advert.as_bytes(),
            &[
                0x02, 0x41, 0x01, 0x1a, 0x2b, 0x3c, 0x4d, 0xa1, 0xb2, 0x00, 0x08, 0xd9, 0x3f, 0xb7,
                0x6c, 0x03, 0x01, 0x03, 0x1a, 0x0a, 0x03, 0x01, 0x8c, 0x17, 0x01, 0x01, 0x20, 0x23,
                0x00, 0x23, 0x02, 0x94, 0xb8, 0x02, 0x09, 0x58, 0x69, 0x61, 0x6f, 0x6d, 0x69, 0x20,
                0x39, 0x39,
            ]
        );
    }

    #[test]
    fn advert_device_id_matches_the_instance_label() {
        let advert = Advert::from_base64(SAMPLE_B64).expect("decodes");
        assert_eq!(advert.device_id().to_text(), "1A2B3C4D");
    }

    #[test]
    fn advert_account_hash_matches_the_vendor_log() {
        // The vendor app logs `new uid_hash A1B2` for this account.
        let advert = Advert::from_base64(SAMPLE_B64).expect("decodes");
        assert_eq!(advert.account_hash(), [0xA1, 0xB2]);
    }

    #[test]
    fn advert_model_name_is_the_phone_model() {
        let advert = Advert::from_base64(SAMPLE_B64).expect("decodes");
        assert_eq!(advert.model_name(), Some("Xiaomi 99"));
    }

    #[test]
    fn rebadging_replaces_the_understood_fields() {
        let source = Advert::from_base64(SAMPLE_B64).expect("decodes");
        let target = crate::did::DidShort::parse("0F1E2D3C").unwrap();
        let rebadged = source.rebadge(target, [0x12, 0x34], "mi-connect-lite");

        assert_eq!(rebadged.device_id(), target);
        assert_eq!(rebadged.account_hash(), [0x12, 0x34]);
        assert_eq!(rebadged.model_name(), Some("mi-connect-lite"));
        // The framing bytes before the device id are carried over untouched.
        assert_eq!(
            &rebadged.as_bytes()[..ADVERT_DID_RANGE.start],
            &source.as_bytes()[..ADVERT_DID_RANGE.start]
        );
        let source_head_end = source.model_tail_start();
        assert_eq!(
            &rebadged.as_bytes()[ADVERT_ACCOUNT_HASH_RANGE.end..source_head_end],
            &source.as_bytes()[ADVERT_ACCOUNT_HASH_RANGE.end..source_head_end]
        );
    }

    #[test]
    fn rebadging_an_advert_without_a_model_appends_one() {
        let bare = Advert::from_bytes(vec![0x02, 0x41, 0x01, 1, 2, 3, 4, 5, 6, 7]).expect("builds");
        let target = crate::did::DidShort::parse("0F1E2D3C").unwrap();
        let rebadged = bare.rebadge(target, [0xAA, 0xBB], "mcl");
        assert_eq!(rebadged.device_id(), target);
        assert_eq!(rebadged.account_hash(), [0xAA, 0xBB]);
        assert_eq!(rebadged.model_name(), Some("mcl"));
    }

    #[test]
    fn rejects_short_payloads() {
        assert_eq!(
            Advert::from_bytes(vec![0, 1, 2]),
            Err(AdvertError::TooShort(3))
        );
    }

    #[test]
    fn rejects_invalid_base64() {
        assert_eq!(
            Advert::from_base64("not base64!!"),
            Err(AdvertError::Base64)
        );
    }

    #[test]
    fn txt_record_round_trips_the_observed_entries() {
        let mut record = TxtRecord::default();
        record.insert(TXT_KEY_APP_DATA, SAMPLE_B64);
        record.insert(TXT_KEY_MEDIUM_TYPE, "256");
        record.insert(TXT_KEY_CAPABILITY_HASH, "64");
        record.insert(TXT_KEY_DEBUG_INFO, "{msg:hello, ifname:wlan0}");
        record.insert(TXT_KEY_TIMESTAMP, "1795178817645");
        record.insert("UnknownKey", "ignored");

        assert_eq!(record.medium_type, Some(256));
        assert_eq!(record.capability_hash, Some(64));
        assert_eq!(record.timestamp_ms, Some(1_795_178_817_645));
        assert!(record.advert.is_some());

        let entries = record.entries();
        assert_eq!(entries.len(), 5);
        assert_eq!(entries[0].0, TXT_KEY_APP_DATA);

        // Re-parsing what we would publish gives the same record back.
        let mut reparsed = TxtRecord::default();
        for (key, value) in entries {
            reparsed.insert(&key, &value);
        }
        assert_eq!(reparsed, record);
    }

    #[test]
    fn unknown_keys_do_not_clear_known_ones() {
        let mut record = TxtRecord::default();
        record.insert(TXT_KEY_MEDIUM_TYPE, "256");
        record.insert("SomethingElse", "1");
        assert_eq!(record.medium_type, Some(256));
    }
}
