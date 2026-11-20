//! The PAKE message the trust service exchanges, as far as it is known.
//!
//! `checkPassword` builds each field by name, so the shapes below are read off the
//! binary rather than guessed. The order of operations inside that one function is:
//!
//! ```text
//! g  = computeGValue(stretchedLskf, ci)          // ci is the party identifier
//! sp = CCRandomGenerateBytes(32)                 // random salt
//! derivedPrivate = hkdfExpand(sp, g, …, 32)      // the X25519 scalar
//! Ya = X25519(derivedPrivate, base)              // our public value
//! ss = calculateX25519SharedSecret(derivedPrivate, Yb0)
//! isk = deriveISK(hex(sid), …, …, ss, "client", ADb)
//! mac = deriveMacKey(isk)
//! Ta  = calculateTa(…, …)
//! ```
//!
//! The field names are the vendor's, taken from its string table: `cipher_suit0`,
//! `ci`, `sid`, `Yb0`, `Ya`, `ChallengeM`, `ChallengeN`, `ADb`, `Ta`, `pwd` and
//! `pwd_file`. Note the case split: `ChallengeM` is a field name while
//! `challengeM` appears only in log text.
//!
//! Three gaps remain, and they are the reason this is a data model rather than a
//! working exchange:
//!
//! * which of the four `deriveISK` values the middle two are — only the first
//!   (`hex(sid)`) and the fourth (the shared secret) are pinned;
//! * the `hkdfExpand` salt and info strings;
//! * the label passed to `computeGValue`, which is `ci` but whose value per role
//!   is not yet observed.
//!
//! Keeping the fields typed makes those three answerable later without rewriting
//! the parser.

use std::collections::BTreeMap;

/// A PAKE message: a JSON object with the vendor's field names.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PakeMessage {
    /// `cipher_suit0` — cipher suite selector.
    pub cipher_suite: Option<u32>,
    /// `ci` — party identifier, used as the generator label.
    pub party: Option<String>,
    /// `sid` — session id, hex encoded.
    pub session_id: Option<Vec<u8>>,
    /// `Yb0` — the peer's public value, hex encoded.
    pub peer_public: Option<Vec<u8>>,
    /// `Ya` — this side's public value, hex encoded.
    pub own_public: Option<Vec<u8>>,
    /// `ChallengeM` — this side's challenge.
    pub challenge_m: Option<Vec<u8>>,
    /// `ChallengeN` — the peer's challenge.
    pub challenge_n: Option<Vec<u8>>,
    /// `ADb` — associated data for the responder.
    pub associated_b: Option<String>,
    /// `Ta` — confirmation tag.
    pub tag: Option<Vec<u8>>,
    /// `pwd` — a password carried in the message.
    pub password: Option<String>,
    /// `pwd_file` — a path to a password file.
    pub password_file: Option<String>,
    /// Fields this model does not name, kept so nothing is silently lost.
    pub other: BTreeMap<String, String>,
}

/// Something in a message did not have the shape the binary implies.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MessageError {
    /// The JSON was malformed.
    #[error("message is not JSON: {0}")]
    Json(String),
    /// A field the protocol needs is absent.
    #[error("message is missing `{0}`")]
    Missing(&'static str),
    /// A hex field was not hex.
    #[error("field `{0}` is not hex")]
    NotHex(&'static str),
    /// A binary field had an unexpected length.
    #[error("field `{0}` is {1} bytes, expected {2}")]
    Length(&'static str, usize, usize),
}

/// Length of every X25519 value and of every challenge.
pub const FIELD_LEN: usize = 32;

fn hex_decode(name: &'static str, text: &str) -> Result<Vec<u8>, MessageError> {
    if text.len() % 2 != 0 || !text.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(MessageError::NotHex(name));
    }
    Ok((0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap_or(0))
        .collect())
}

impl PakeMessage {
    /// Parses a message from JSON text.
    pub fn parse(text: &str) -> Result<Self, MessageError> {
        let value: serde_json::Value =
            serde_json::from_str(text).map_err(|error| MessageError::Json(error.to_string()))?;
        let object = value
            .as_object()
            .ok_or_else(|| MessageError::Json("not an object".to_owned()))?;

        let mut message = Self::default();
        for (key, value) in object {
            let text = match value {
                serde_json::Value::String(text) => Some(text.clone()),
                serde_json::Value::Number(number) => Some(number.to_string()),
                _ => None,
            };
            match key.as_str() {
                "cipher_suit0" => {
                    message.cipher_suite = text.and_then(|text| text.parse().ok());
                }
                "ci" => message.party = text,
                "sid" => message.session_id = Some(hex_decode("sid", &string_of(value)?)?),
                "Yb0" => message.peer_public = Some(hex_decode("Yb0", &string_of(value)?)?),
                "Ya" => message.own_public = Some(hex_decode("Ya", &string_of(value)?)?),
                "ChallengeM" => {
                    message.challenge_m = Some(hex_decode("ChallengeM", &string_of(value)?)?);
                }
                "ChallengeN" => {
                    message.challenge_n = Some(hex_decode("ChallengeN", &string_of(value)?)?);
                }
                "ADb" => message.associated_b = text,
                "Ta" => message.tag = Some(hex_decode("Ta", &string_of(value)?)?),
                "pwd" => message.password = text,
                "pwd_file" => message.password_file = text,
                other => {
                    if let Some(text) = text {
                        message.other.insert(other.to_owned(), text);
                    }
                }
            }
        }
        Ok(message)
    }

    /// Checks the lengths the protocol fixes.
    pub fn check_lengths(&self) -> Result<(), MessageError> {
        for (name, field) in [
            ("Yb0", &self.peer_public),
            ("Ya", &self.own_public),
            ("ChallengeM", &self.challenge_m),
            ("ChallengeN", &self.challenge_n),
        ] {
            if let Some(bytes) = field {
                if bytes.len() != FIELD_LEN {
                    return Err(MessageError::Length(name, bytes.len(), FIELD_LEN));
                }
            }
        }
        Ok(())
    }

    /// Renders back to JSON, for building an outgoing message.
    #[must_use]
    pub fn to_json(&self) -> String {
        let mut object = serde_json::Map::new();
        if let Some(suite) = self.cipher_suite {
            object.insert("cipher_suit0".to_owned(), suite.into());
        }
        let mut put_hex = |key: &str, bytes: &Option<Vec<u8>>| {
            if let Some(bytes) = bytes {
                object.insert(key.to_owned(), hex_encode(bytes).into());
            }
        };
        put_hex("sid", &self.session_id);
        put_hex("Yb0", &self.peer_public);
        put_hex("Ya", &self.own_public);
        put_hex("ChallengeM", &self.challenge_m);
        put_hex("ChallengeN", &self.challenge_n);
        put_hex("Ta", &self.tag);
        if let Some(party) = &self.party {
            object.insert("ci".to_owned(), party.clone().into());
        }
        if let Some(associated) = &self.associated_b {
            object.insert("ADb".to_owned(), associated.clone().into());
        }
        for (key, value) in &self.other {
            object.insert(key.clone(), value.clone().into());
        }
        serde_json::Value::Object(object).to_string()
    }
}

fn string_of(value: &serde_json::Value) -> Result<String, MessageError> {
    value
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| MessageError::Json("expected a string".to_owned()))
}

/// Renders bytes as lowercase hex.
#[must_use]
pub fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_fields_the_binary_names() {
        let text = r#"{
            "cipher_suit0": 1,
            "ci": "A",
            "sid": "0011",
            "Yb0": "0f1e2d3c0f1e2d3c0f1e2d3c0f1e2d3c0f1e2d3c0f1e2d3c0f1e2d3c0f1e2d3c",
            "ChallengeM": "0000000000000000000000000000000000000000000000000000000000000001",
            "ADb": "peer",
            "Ta": "abcd"
        }"#;
        let message = PakeMessage::parse(text).expect("parses");
        assert_eq!(message.cipher_suite, Some(1));
        assert_eq!(message.party.as_deref(), Some("A"));
        assert_eq!(message.session_id, Some(vec![0x00, 0x11]));
        assert_eq!(message.peer_public.as_ref().unwrap().len(), FIELD_LEN);
        assert_eq!(message.associated_b.as_deref(), Some("peer"));
        assert_eq!(message.tag, Some(vec![0xab, 0xcd]));
        message.check_lengths().expect("lengths agree");
    }

    #[test]
    fn unknown_fields_are_kept_rather_than_dropped() {
        let message = PakeMessage::parse(r#"{"unknown": "kept"}"#).expect("parses");
        assert_eq!(
            message.other.get("unknown").map(String::as_str),
            Some("kept")
        );
    }

    #[test]
    fn a_wrong_length_is_reported_with_the_field_name() {
        let message = PakeMessage::parse(r#"{"Yb0": "0011"}"#).expect("parses");
        assert_eq!(
            message.check_lengths(),
            Err(MessageError::Length("Yb0", 2, FIELD_LEN))
        );
    }

    #[test]
    fn non_hex_binary_fields_are_refused() {
        assert_eq!(
            PakeMessage::parse(r#"{"sid": "zz"}"#),
            Err(MessageError::NotHex("sid"))
        );
        assert_eq!(
            PakeMessage::parse(r#"{"Ta": "abc"}"#),
            Err(MessageError::NotHex("Ta"))
        );
    }

    #[test]
    fn round_trips_through_json() {
        let mut message = PakeMessage {
            cipher_suite: Some(1),
            party: Some("B".to_owned()),
            session_id: Some(vec![0, 0x11]),
            own_public: Some(vec![7; FIELD_LEN]),
            associated_b: Some("peer".to_owned()),
            ..PakeMessage::default()
        };
        message.other.insert("extra".to_owned(), "x".to_owned());
        let text = message.to_json();
        let back = PakeMessage::parse(&text).expect("parses");
        assert_eq!(back, message);
    }

    #[test]
    fn a_non_object_is_refused() {
        assert!(matches!(
            PakeMessage::parse("[1,2]"),
            Err(MessageError::Json(_))
        ));
    }
}
