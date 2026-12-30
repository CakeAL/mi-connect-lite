//! Device identifiers used by the lyra stack.
//!
//! lyra identifies a peer twice:
//!
//! * a long id (`lyra_did`), eight base64url characters carrying 48 bits, and
//! * a short id (`lyra_did_short`), eight uppercase hex characters carrying 32 bits.
//!
//! The short id is the **first four bytes** of the decoded long id. Verified
//! against two live devices on this network:
//!
//! ```text
//! Gis8TVpr -> 1A 2B 3C 4D 5A 6B -> 1A2B3C4D   (phone)
//! Dx4tPFpr -> 0F 1E 2D 3C 5A 6B -> 0F1E2D3C   (this Mac)
//! ```
//!
//! The trailing two bytes of the long id are not part of the short id; what they
//! carry is still unknown, so [`DidLong::trailer`] exposes them rather than
//! discarding them.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

/// Number of characters in a long device id.
pub const DID_LONG_LEN: usize = 8;

/// Number of characters in a short device id.
pub const DID_SHORT_LEN: usize = 8;

/// Bytes carried by a long device id once decoded.
pub const DID_LONG_BYTES: usize = 6;

/// Something that went wrong converting between the two id forms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DidError {
    /// The input was not exactly [`DID_LONG_LEN`] characters long.
    #[error("expected {expected} characters, got {actual}")]
    Length {
        /// Required length.
        expected: usize,
        /// Length that was supplied.
        actual: usize,
    },
    /// The input contained a character outside the base64url alphabet.
    #[error("invalid base64url character `{0}`")]
    Alphabet(char),
    /// The input contained non-uppercase or non-hex characters.
    #[error("invalid uppercase hex character `{0}`")]
    Hex(char),
}

/// The long form of a lyra device id: eight base64url characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DidLong([u8; DID_LONG_BYTES]);

impl DidLong {
    /// Wraps six raw bytes as a long id.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; DID_LONG_BYTES]) -> Self {
        Self(bytes)
    }

    /// Parses the eight-character textual form.
    pub fn parse(text: &str) -> Result<Self, DidError> {
        if text.len() != DID_LONG_LEN {
            return Err(DidError::Length {
                expected: DID_LONG_LEN,
                actual: text.len(),
            });
        }
        let decoded = URL_SAFE_NO_PAD
            .decode(text)
            .or_else(|_| URL_SAFE_NO_PAD.decode(pad(text)))
            .map_err(|_| {
                DidError::Alphabet(
                    text.chars()
                        .find(|c| !c.is_ascii_alphanumeric() && *c != '_' && *c != '-')
                        .unwrap_or('?'),
                )
            })?;
        if decoded.len() != DID_LONG_BYTES {
            return Err(DidError::Length {
                expected: DID_LONG_BYTES,
                actual: decoded.len(),
            });
        }
        let mut bytes = [0_u8; DID_LONG_BYTES];
        bytes.copy_from_slice(&decoded);
        Ok(Self(bytes))
    }

    /// The raw six bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; DID_LONG_BYTES] {
        &self.0
    }

    /// The trailing two bytes, whose purpose is not yet understood.
    #[must_use]
    pub const fn trailer(&self) -> [u8; 2] {
        [self.0[4], self.0[5]]
    }

    /// The eight-character textual form.
    #[must_use]
    pub fn to_text(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.0)
    }

    /// The short id this long id maps to.
    #[must_use]
    pub const fn short(&self) -> DidShort {
        DidShort([self.0[0], self.0[1], self.0[2], self.0[3]])
    }
}

impl std::fmt::Display for DidLong {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.to_text())
    }
}

/// The short form of a lyra device id: eight uppercase hex characters.
///
/// This is what appears in mDNS instance and host names, in the `dc_id` of an
/// express channel and in device-list output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DidShort([u8; 4]);

impl DidShort {
    /// Wraps four raw bytes as a short id.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 4]) -> Self {
        Self(bytes)
    }

    /// Parses the eight-character uppercase hex form.
    pub fn parse(text: &str) -> Result<Self, DidError> {
        if text.len() != DID_SHORT_LEN {
            return Err(DidError::Length {
                expected: DID_SHORT_LEN,
                actual: text.len(),
            });
        }
        let mut bytes = [0_u8; 4];
        let raw = text.as_bytes();
        for (index, slot) in bytes.iter_mut().enumerate() {
            let hi = hex_value(raw[index * 2])?;
            let lo = hex_value(raw[index * 2 + 1])?;
            *slot = (hi << 4) | lo;
        }
        Ok(Self(bytes))
    }

    /// The raw four bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 4] {
        &self.0
    }

    /// The eight-character uppercase hex form.
    #[must_use]
    pub fn to_text(&self) -> String {
        use std::fmt::Write as _;
        let mut out = String::with_capacity(DID_SHORT_LEN);
        for byte in self.0 {
            // Writing into a String cannot fail.
            let _ = write!(out, "{byte:02X}");
        }
        out
    }

    /// The mDNS instance name this id uses under `_lyra-mdns._udp`.
    #[must_use]
    pub fn mdns_instance(&self) -> String {
        format!("{}.{}", self.to_text(), crate::discovery::SERVICE_TYPE)
    }

    /// The mDNS host name this id claims on the local domain.
    #[must_use]
    pub fn mdns_hostname(&self) -> String {
        format!("{}.local", self.to_text())
    }
}

impl std::fmt::Display for DidShort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.to_text())
    }
}

fn hex_value(byte: u8) -> Result<u8, DidError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        other => Err(DidError::Hex(char::from(other))),
    }
}

fn pad(text: &str) -> String {
    let mut owned = text.to_owned();
    while !owned.len().is_multiple_of(4) {
        owned.push('=');
    }
    owned
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both vectors were captured from the live vendor app log:
    /// the phone and this Mac talking to each other.
    #[test]
    fn real_device_pairs() {
        let phone = DidLong::parse("Gis8TVpr").expect("phone long id");
        assert_eq!(phone.as_bytes(), &[0x1A, 0x2B, 0x3C, 0x4D, 0x5A, 0x6B]);
        assert_eq!(phone.short(), DidShort::parse("1A2B3C4D").unwrap());
        assert_eq!(phone.short().to_text(), "1A2B3C4D");
        assert_eq!(phone.trailer(), [0x5A, 0x6B]);

        let mac = DidLong::parse("Dx4tPFpr").expect("mac long id");
        assert_eq!(mac.as_bytes(), &[0x0F, 0x1E, 0x2D, 0x3C, 0x5A, 0x6B]);
        assert_eq!(mac.short(), DidShort::parse("0F1E2D3C").unwrap());
        assert_eq!(mac.short().to_text(), "0F1E2D3C");
    }

    #[test]
    fn long_id_round_trips_through_text() {
        let id = DidLong::parse("Gis8TVpr").unwrap();
        assert_eq!(DidLong::parse(&id.to_text()).unwrap(), id);
    }

    #[test]
    fn short_id_round_trips_through_text() {
        let id = DidShort::parse("0F1E2D3C").unwrap();
        assert_eq!(DidShort::parse(&id.to_text()).unwrap(), id);
    }

    #[test]
    fn short_id_is_uppercase_in_text_form() {
        let id = DidShort::from_bytes([0x0a, 0xbc, 0xde, 0xf0]);
        assert_eq!(id.to_text(), "0ABCDEF0");
    }

    #[test]
    fn rejects_wrong_lengths() {
        assert_eq!(
            DidLong::parse("abc"),
            Err(DidError::Length {
                expected: 8,
                actual: 3
            })
        );
        assert_eq!(
            DidShort::parse("9160C32"),
            Err(DidError::Length {
                expected: 8,
                actual: 7
            })
        );
    }

    #[test]
    fn rejects_lowercase_hex() {
        assert_eq!(DidShort::parse("1a2b3c4d"), Err(DidError::Hex('a')));
    }

    #[test]
    fn mdn_names_use_the_short_id() {
        let id = DidShort::parse("1A2B3C4D").unwrap();
        assert_eq!(id.mdns_instance(), "1A2B3C4D._lyra-mdns._udp.local");
        assert_eq!(id.mdns_hostname(), "1A2B3C4D.local");
    }
}
