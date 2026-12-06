//! Pure-Rust `MiTrustService` (`com.xiaomi.trustservice:mitrustservice`) state machine and TLV/crypto helpers.
//!
//! Aligns byte-for-byte with `MiTrustService.framework`:
//! - TLS handshake events (`595 -> 593`, `594`),
//! - capability / bind status check (`578 -> 577`),
//! - one-time RSA-2048 identity binding (`546 -> 547`, AES-ECB-PKCS7 + HMAC-SHA256),
//! - Touch ID challenge-response unlock (`562 -> 563 flash_timestamp + auth_token_A`).

use std::fmt::Write as _;

use aes::Aes128;
use aes::Aes256;
use aes::cipher::{BlockEncrypt, KeyInit};
use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Default session key hex used in `MiTrustService::TLS1` (`server_done`).
pub const DEFAULT_SESSION_KEY_HEX: &str =
    "1234567890123456123456789012345612345678901234561234567890123456";

/// JSON `event_name` for `MiTrustService` TLS client hello (`595`).
pub const EVENT_TLS1_REQ: i32 = 595;
/// JSON `event_name` for `MiTrustService` TLS server done (`593`).
pub const EVENT_TLS1_RESP: i32 = 593;
/// JSON `event_name` for `MiTrustService` TLS session key update (`594`).
pub const EVENT_TLS3_REQ: i32 = 594;

/// JSON `event_name` for phone status check request (`578`).
pub const EVENT_STATUS_REQ: i32 = 578;
/// JSON `event_name` for Mac status response (`577`).
pub const EVENT_STATUS_RESP: i32 = 577;

/// JSON `event_name` for phone bind request (`546`).
pub const EVENT_BIND_REQ: i32 = 546;
/// JSON `event_name` for Mac bind response (`547`).
pub const EVENT_BIND_RESP: i32 = 547;
/// JSON `event_name` for cancel binding (`537`).
pub const EVENT_BIND_CANCEL: i32 = 537;

/// JSON `event_name` for phone unlock challenge request (`562`).
pub const EVENT_AUTH_REQ: i32 = 562;
/// JSON `event_name` for Mac unlock response (`563`).
pub const EVENT_AUTH_RESP: i32 = 563;
/// JSON `event_name` for cancel auth (`561`).
pub const EVENT_AUTH_CANCEL: i32 = 561;

/// TLV tag for RSA signature bytes (`auth_token_A`).
pub const TAG_SIG: u8 = 0x01;
/// TLV tag for `shared_auth_id` (`local_said` 32B).
pub const TAG_SAID: u8 = 0x10;
/// TLV tag for authentication level (`0x02`).
pub const TAG_LEVEL: u8 = 0x11;
/// TLV tag for remote challenge bytes.
pub const TAG_CHALLENGE: u8 = 0x12;
/// TLV tag for platform byte (`0x30` = macOS).
pub const TAG_PLATFORM: u8 = 0x13;
/// macOS platform identifier (`'0' = 0x30`).
pub const PLATFORM_MAC: u8 = 0x30;
/// Combined TLV tag used in `identityPubkeyA` (`PLATFORM_MAC | 0x03 = 0x33`).
pub const BIND_PUBKEY_TLV_TAG: u8 = 0x33;

const DEFAULT_UNLOCK_AUTH_LEVEL: u8 = 0x02;

/// Errors returned while decoding or constructing `MiTrustService` frames.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TrustError {
    /// Input JSON payload failed to parse or lacked a required field.
    #[error("invalid MiTrustService JSON: {0}")]
    InvalidJson(String),
    /// Hex string was malformed or had an unexpected byte length.
    #[error("invalid hex string: {0}")]
    InvalidHex(String),
    /// RSA PKCS#1 public key DER length was not 270 bytes (`SecKeyCopyExternalRepresentation` RSA-2048).
    #[error("unexpected RSA PKCS#1 public key length {0} (expected 270 bytes)")]
    InvalidRsaPubkeyLen(usize),
    /// Symmetric key length was neither 16 nor 32 bytes.
    #[error("unsupported AES session key length {0} bytes")]
    InvalidAesKeyLen(usize),
    /// TLV payload inside `auth_token_B` was truncated or lacked a challenge item (`0x12`).
    #[error("invalid auth_token_B TLV: {0}")]
    InvalidAuthToken(String),
    /// No pending bind/auth operation matched completion.
    #[error("no pending trust operation for completion")]
    NoPendingOperation,
}

/// Action required after processing an inbound `MiTrustService` JSON message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustStep {
    /// No further host action required; send any `replies` immediately.
    Reply {
        /// Zero or more JSON strings to send on the channel immediately.
        replies: Vec<String>,
    },
    /// Phone requested one-time identity binding (`546`); host should obtain/generate RSA-2048 pubkey.
    NeedBind {
        /// Optional `shared_auth_id_B` sent by the phone.
        peer_said: String,
    },
    /// Phone requested Touch ID authentication (`562`); send `replies` (`flash_timestamp`) immediately
    /// and ask host to prompt Touch ID + sign `prefix_bytes` with RSA PKCS#1 v1.5 SHA-256.
    NeedTouchIdSign {
        /// Immediate acknowledgement JSON messages (`563` with `flash_timestamp: true`).
        immediate_replies: Vec<String>,
        /// Exact prefix bytes (`count=0x05 || TLV(0x10..0x13)`) to sign with the local RSA private key.
        prefix_bytes: Vec<u8>,
    },
    /// Phone cancelled the ongoing bind or auth operation (`537` / `561`).
    Cancelled,
}

/// Stateful handler for one `com.xiaomi.trustservice:mitrustservice` channel.
#[derive(Debug, Clone)]
pub struct TrustChannelSession {
    did_short: String,
    user_id: String,
    session_key_hex: String,
    cached_rsa_pub_pkcs1: Option<Vec<u8>>,
    touch_id_available: bool,
    pending_auth_prefix: Option<Vec<u8>>,
    pending_bind: bool,
}

impl TrustChannelSession {
    /// Creates a new `MiTrustService` channel state machine for `(did_short, user_id)`.
    #[must_use]
    pub fn new(
        did_short: impl Into<String>,
        user_id: impl Into<String>,
        cached_rsa_pub_pkcs1: Option<Vec<u8>>,
        touch_id_available: bool,
    ) -> Self {
        Self {
            did_short: did_short.into(),
            user_id: user_id.into(),
            session_key_hex: DEFAULT_SESSION_KEY_HEX.to_owned(),
            cached_rsa_pub_pkcs1,
            touch_id_available,
            pending_auth_prefix: None,
            pending_bind: false,
        }
    }

    /// Updates local cached RSA public key and Touch ID availability.
    pub fn update_capability(
        &mut self,
        cached_rsa_pub_pkcs1: Option<Vec<u8>>,
        touch_id_available: bool,
    ) {
        self.cached_rsa_pub_pkcs1 = cached_rsa_pub_pkcs1;
        self.touch_id_available = touch_id_available;
    }

    /// Processes a single incoming JSON message from the `com.xiaomi.trustservice:mitrustservice` channel.
    pub fn handle_incoming_json(&mut self, json_str: &str) -> Result<TrustStep, TrustError> {
        let val: Value =
            serde_json::from_str(json_str).map_err(|e| TrustError::InvalidJson(e.to_string()))?;
        let raw_event = val
            .get("event_name")
            .and_then(Value::as_i64)
            .and_then(|n| i32::try_from(n).ok())
            .ok_or_else(|| TrustError::InvalidJson("missing integer event_name".to_owned()))?;
        let event_name = val
            .get("override_event_name")
            .and_then(Value::as_i64)
            .and_then(|n| i32::try_from(n).ok())
            .unwrap_or(raw_event);

        if let Some(err_code) = val.get("error_code").and_then(Value::as_i64) {
            if matches!(event_name, EVENT_BIND_CANCEL | 544..=548) {
                self.pending_bind = false;
            } else if matches!(event_name, 560..=564) {
                self.pending_auth_prefix = None;
            }
            return Err(TrustError::InvalidJson(format!(
                "remote reported error_code {err_code} on event {event_name}"
            )));
        }

        match event_name {
            EVENT_TLS1_REQ => {
                let reply = json!({
                    "event_name": EVENT_TLS1_RESP,
                    "sessionkey": DEFAULT_SESSION_KEY_HEX,
                    "server_done": "server_done",
                })
                .to_string();
                Ok(TrustStep::Reply {
                    replies: vec![reply],
                })
            }
            EVENT_TLS3_REQ => {
                if let Some(sk) = val.get("sessionkey").and_then(Value::as_str)
                    && !sk.is_empty()
                {
                    sk.clone_into(&mut self.session_key_hex);
                }
                Ok(TrustStep::Reply {
                    replies: Vec::new(),
                })
            }
            EVENT_STATUS_REQ => {
                let reply = self.build_status_response()?;
                Ok(TrustStep::Reply {
                    replies: vec![reply],
                })
            }
            EVENT_BIND_REQ => {
                self.pending_auth_prefix = None;
                if let Some(pk) = self.cached_rsa_pub_pkcs1.clone() {
                    self.pending_bind = true;
                    let reply = self.complete_bind(&pk)?;
                    return Ok(TrustStep::Reply {
                        replies: vec![reply],
                    });
                }
                self.pending_bind = true;
                let peer_said = val
                    .get("shared_auth_id_B")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                Ok(TrustStep::NeedBind { peer_said })
            }
            EVENT_AUTH_REQ => {
                let token_b = val
                    .get("auth_token_B")
                    .and_then(Value::as_str)
                    .ok_or_else(|| TrustError::InvalidJson("missing auth_token_B".to_owned()))?;
                let challenge = parse_auth_token_challenge(token_b)?;
                let said = local_said(&self.did_short, &self.user_id);
                let prefix = build_auth_token_prefix(&said, &challenge);
                self.pending_auth_prefix = Some(prefix.clone());
                self.pending_bind = false;
                let ack = json!({
                    "event_name": EVENT_AUTH_RESP,
                    "flash_timestamp": true,
                })
                .to_string();
                Ok(TrustStep::NeedTouchIdSign {
                    immediate_replies: vec![ack],
                    prefix_bytes: prefix,
                })
            }
            EVENT_BIND_CANCEL | EVENT_AUTH_CANCEL => {
                self.pending_bind = false;
                self.pending_auth_prefix = None;
                Ok(TrustStep::Cancelled)
            }
            _ => Ok(TrustStep::Reply {
                replies: Vec::new(),
            }),
        }
    }

    /// Completes a pending `EVENT_BIND_REQ` (`546`) with the local RSA-2048 PKCS#1 public key (270 bytes).
    pub fn complete_bind(&mut self, rsa_pub_pkcs1: &[u8]) -> Result<String, TrustError> {
        if !self.pending_bind {
            return Err(TrustError::NoPendingOperation);
        }
        self.pending_bind = false;
        let transformed = trans_rsa_pubkey(rsa_pub_pkcs1)?;
        self.cached_rsa_pub_pkcs1 = Some(rsa_pub_pkcs1.to_vec());

        let said_hex = bytes_to_hex_lower(&local_said(&self.did_short, &self.user_id));
        let tlv_pub = combine_tlv_data_items(&[(BIND_PUBKEY_TLV_TAG, &transformed)]);
        let identity_pubkey_a = bytes_to_hex_lower(&tlv_pub);

        let inner_json = json!({
            "shared_auth_id_A": said_hex,
            "identityPubkeyA": identity_pubkey_a,
            "pubkey_signer": "apple",
        })
        .to_string();

        let key = hex_to_bytes(&self.session_key_hex)?;
        let cipher = aes_ecb_pkcs7_encrypt(inner_json.as_bytes(), &key)?;
        let cipher_hex = bytes_to_hex_lower(&cipher);
        let mac_hex = hmac_sha256_hex(cipher_hex.as_bytes(), &key)?;

        Ok(json!({
            "event_name": EVENT_BIND_RESP,
            "ciphertext": cipher_hex,
            "hmac": mac_hex,
        })
        .to_string())
    }

    /// Completes a pending `EVENT_AUTH_REQ` (`562`) with an RSA PKCS#1 v1.5 SHA-256 signature over `prefix_bytes`.
    pub fn complete_auth(&mut self, rsa_signature: &[u8]) -> Result<String, TrustError> {
        let prefix = self
            .pending_auth_prefix
            .take()
            .ok_or(TrustError::NoPendingOperation)?;
        let token_a = finalize_auth_token_hex(&prefix, rsa_signature);
        Ok(json!({
            "event_name": EVENT_AUTH_RESP,
            "auth_token_A": token_a,
        })
        .to_string())
    }

    /// Cancels and clears any pending bind/auth operation.
    pub fn clear_pending(&mut self) {
        self.pending_bind = false;
        self.pending_auth_prefix = None;
    }

    /// Formats a standard `MiTrustService::sendErrorMsg` JSON response.
    #[must_use]
    pub fn build_error_reply(event_name: i32, error_code: i32) -> String {
        json!({
            "event_name": event_name,
            "error_code": error_code,
        })
        .to_string()
    }

    fn build_status_response(&self) -> Result<String, TrustError> {
        let said_hex = bytes_to_hex_lower(&local_said(&self.did_short, &self.user_id));
        let mut map = serde_json::Map::new();
        map.insert("event_name".to_owned(), Value::from(EVENT_STATUS_RESP));
        map.insert("quick_auth_version_max".to_owned(), Value::from(2));
        map.insert("quick_auth_version_min".to_owned(), Value::from(2));
        map.insert("shared_auth_id_A".to_owned(), Value::String(said_hex));
        if let Some(pk) = &self.cached_rsa_pub_pkcs1 {
            map.insert("shared_auth_status_A".to_owned(), Value::Bool(true));
            map.insert(
                "pubkey_hash_A".to_owned(),
                Value::String(pubkey_hash_hex(pk)?),
            );
        } else {
            map.insert("shared_auth_status_A".to_owned(), Value::Bool(false));
        }
        map.insert(
            "auth_support_A".to_owned(),
            Value::Bool(self.touch_id_available),
        );
        map.insert("locksetting_password_type".to_owned(), Value::Bool(true));
        map.insert("locksetting_strength_A".to_owned(), Value::from(2));
        if self.touch_id_available {
            map.insert("finger_status_A".to_owned(), Value::Bool(true));
            map.insert("finger_strength_A".to_owned(), Value::from(2));
        }
        map.insert("remote_password_is_support".to_owned(), Value::Bool(true));
        map.insert("remote_password_version_max".to_owned(), Value::from(2));
        map.insert("remote_password_version_min".to_owned(), Value::from(2));
        Ok(Value::Object(map).to_string())
    }
}

/// Computes `MiTrustService::getLocalSaid()` = `SHA-256(user_id || did_short)`.
#[must_use]
pub fn local_said(did_short: &str, user_id: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(user_id.as_bytes());
    hasher.update(did_short.as_bytes());
    hasher.finalize().into()
}

/// Converts a 270-byte Apple `SecKeyCopyExternalRepresentation` RSA-2048 PKCS#1 public key
/// into Xiaomi's 267-byte `(n_len_le || modulus[256] || e_len_le || exponent[3])` format.
pub fn trans_rsa_pubkey(pkcs1_der: &[u8]) -> Result<Vec<u8>, TrustError> {
    if pkcs1_der.len() != 270 {
        return Err(TrustError::InvalidRsaPubkeyLen(pkcs1_der.len()));
    }
    let mut out = Vec::with_capacity(4 + 256 + 4 + 3);
    out.extend_from_slice(&256_u32.to_le_bytes());
    out.extend_from_slice(&pkcs1_der[9..265]);
    out.extend_from_slice(&3_u32.to_le_bytes());
    out.extend_from_slice(&pkcs1_der[267..270]);
    Ok(out)
}

/// Computes `bytesToHexString(sha256Hash(transRSAPubkey(pkcs1_der)))`.
pub fn pubkey_hash_hex(pkcs1_der: &[u8]) -> Result<String, TrustError> {
    let transformed = trans_rsa_pubkey(pkcs1_der)?;
    let digest: [u8; 32] = Sha256::digest(&transformed).into();
    Ok(bytes_to_hex_lower(&digest))
}

/// Encodes `(tag, value)` items as Xiaomi `combine_tlv_data_items`:
/// `u32::from(tag).to_le_bytes() || u32::try_from(len).to_le_bytes() || value`.
#[must_use]
pub fn combine_tlv_data_items(items: &[(u8, &[u8])]) -> Vec<u8> {
    let total: usize = items.iter().map(|(_, v)| 8 + v.len()).sum();
    let mut out = Vec::with_capacity(total);
    for &(tag, val) in items {
        out.extend_from_slice(&u32::from(tag).to_le_bytes());
        let len = u32::try_from(val.len()).unwrap_or(u32::MAX);
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(val);
    }
    out
}

/// Encrypts `plaintext` with AES-128-ECB or AES-256-ECB + PKCS#7 padding matching `CommonCrypto` `aesEncrypt`.
pub fn aes_ecb_pkcs7_encrypt(plaintext: &[u8], key: &[u8]) -> Result<Vec<u8>, TrustError> {
    let pad = 16 - (plaintext.len() % 16);
    let mut buf = Vec::with_capacity(plaintext.len() + pad);
    buf.extend_from_slice(plaintext);
    #[allow(clippy::cast_possible_truncation)]
    buf.resize(plaintext.len() + pad, pad as u8);

    match key.len() {
        16 => {
            let cipher =
                Aes128::new_from_slice(key).map_err(|_| TrustError::InvalidAesKeyLen(key.len()))?;
            for chunk in buf.chunks_exact_mut(16) {
                cipher.encrypt_block(chunk.into());
            }
            Ok(buf)
        }
        32 => {
            let cipher =
                Aes256::new_from_slice(key).map_err(|_| TrustError::InvalidAesKeyLen(key.len()))?;
            for chunk in buf.chunks_exact_mut(16) {
                cipher.encrypt_block(chunk.into());
            }
            Ok(buf)
        }
        other => Err(TrustError::InvalidAesKeyLen(other)),
    }
}

/// Computes lowercase hex `HMAC-SHA256(key, data)` matching `MiTrustService::hmacSha256`.
pub fn hmac_sha256_hex(data: &[u8], key: &[u8]) -> Result<String, TrustError> {
    type HmacSha256 = Hmac<Sha256>;
    let mut mac = <HmacSha256 as Mac>::new_from_slice(key)
        .map_err(|_| TrustError::InvalidAesKeyLen(key.len()))?;
    mac.update(data);
    let result = mac.finalize().into_bytes();
    Ok(bytes_to_hex_lower(&result))
}

/// Parses `auth_token_B` hex string from `MiTrustService::startAuth` and extracts tag `0x12` (`challenge`).
pub fn parse_auth_token_challenge(token_b_hex: &str) -> Result<Vec<u8>, TrustError> {
    let bytes = hex_to_bytes(token_b_hex)?;
    if bytes.is_empty() {
        return Err(TrustError::InvalidAuthToken(
            "empty auth_token_B".to_owned(),
        ));
    }
    let count = usize::from(bytes[0]);
    let mut offset = 1_usize;
    let mut challenge: Option<Vec<u8>> = None;
    for _ in 0..count {
        if offset + 5 > bytes.len() {
            return Err(TrustError::InvalidAuthToken(
                "truncated TLV entry header".to_owned(),
            ));
        }
        let tag = bytes[offset];
        let len = usize::try_from(u32::from_le_bytes([
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
            bytes[offset + 4],
        ]))
        .map_err(|_| TrustError::InvalidAuthToken("length overflow".to_owned()))?;
        offset += 5;
        let end = offset
            .checked_add(len)
            .ok_or_else(|| TrustError::InvalidAuthToken("length overrun".to_owned()))?;
        if end > bytes.len() {
            return Err(TrustError::InvalidAuthToken(
                "truncated TLV entry body".to_owned(),
            ));
        }
        if tag == TAG_CHALLENGE {
            challenge = Some(bytes[offset..end].to_vec());
        }
        offset = end;
    }
    challenge.ok_or_else(|| TrustError::InvalidAuthToken("missing challenge tag 0x12".to_owned()))
}

/// Builds the exact byte prefix passed to `quickauth::IQuickAuth::authForUsing` / RSA signing:
/// `[0x05] || TLV(0x10: said) || TLV(0x11: level=2) || TLV(0x12: challenge) || TLV(0x13: platform=0x30)`.
#[must_use]
pub fn build_auth_token_prefix(said: &[u8; 32], challenge: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + (5 + 32) + (5 + 1) + (5 + challenge.len()) + (5 + 1));
    out.push(0x05);
    push_auth_tlv(&mut out, TAG_SAID, said);
    push_auth_tlv(&mut out, TAG_LEVEL, &[DEFAULT_UNLOCK_AUTH_LEVEL]);
    push_auth_tlv(&mut out, TAG_CHALLENGE, challenge);
    push_auth_tlv(&mut out, TAG_PLATFORM, &[PLATFORM_MAC]);
    out
}

/// Appends the final `0x01` RSA signature TLV item to `prefix` and returns lowercase hex `auth_token_A`.
#[must_use]
pub fn finalize_auth_token_hex(prefix: &[u8], rsa_signature: &[u8]) -> String {
    let mut full = Vec::with_capacity(prefix.len() + 5 + rsa_signature.len());
    full.extend_from_slice(prefix);
    push_auth_tlv(&mut full, TAG_SIG, rsa_signature);
    bytes_to_hex_lower(&full)
}

fn push_auth_tlv(out: &mut Vec<u8>, tag: u8, val: &[u8]) {
    out.push(tag);
    let len = u32::try_from(val.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(val);
}

/// Encodes bytes as lowercase hex matching C++ `std::hex << setw(2) << setfill('0')`.
#[must_use]
pub fn bytes_to_hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Decodes a hex string into bytes, rejecting odd lengths and non-hex characters.
pub fn hex_to_bytes(hex: &str) -> Result<Vec<u8>, TrustError> {
    let s = hex.trim();
    if s.len() % 2 != 0 {
        return Err(TrustError::InvalidHex("odd hex length".to_owned()));
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let bytes = s.as_bytes();
    for i in (0..bytes.len()).step_by(2) {
        let pair = std::str::from_utf8(&bytes[i..i + 2])
            .map_err(|_| TrustError::InvalidHex("non-utf8 hex".to_owned()))?;
        let val = u8::from_str_radix(pair, 16)
            .map_err(|_| TrustError::InvalidHex(format!("bad hex byte {pair:?}")))?;
        out.push(val);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_pkcs1_pubkey() -> Vec<u8> {
        let mut der = vec![0x30, 0x82, 0x01, 0x0a, 0x02, 0x82, 0x01, 0x01, 0x00];
        der.extend((0..256).map(|i| u8::try_from((i * 7 + 3) % 256).unwrap_or(0)));
        der.extend_from_slice(&[0x02, 0x03, 0x01, 0x00, 0x01]);
        assert_eq!(der.len(), 270);
        der
    }

    #[test]
    fn trans_rsa_pubkey_extracts_modulus_and_exponent() {
        let pk = sample_pkcs1_pubkey();
        let transformed = trans_rsa_pubkey(&pk).expect("trans_rsa_pubkey");
        assert_eq!(transformed.len(), 267);
        assert_eq!(&transformed[0..4], &256_u32.to_le_bytes());
        assert_eq!(&transformed[4..260], &pk[9..265]);
        assert_eq!(&transformed[260..264], &3_u32.to_le_bytes());
        assert_eq!(&transformed[264..267], &[0x01, 0x00, 0x01]);
        assert_eq!(
            trans_rsa_pubkey(&[0_u8; 10]),
            Err(TrustError::InvalidRsaPubkeyLen(10))
        );
    }

    #[test]
    fn aes_ecb_and_hmac_match_expected_lengths_and_pkcs7() {
        let key = hex_to_bytes(DEFAULT_SESSION_KEY_HEX).expect("key");
        assert_eq!(key.len(), 32);
        let cipher_exact = aes_ecb_pkcs7_encrypt(&[0x41; 16], &key).expect("encrypt");
        // PKCS#7 always adds a full 16-byte padding block when input is block-aligned.
        assert_eq!(cipher_exact.len(), 32);
        let mac = hmac_sha256_hex(b"hello", &key).expect("hmac");
        assert_eq!(mac.len(), 64);
    }

    #[test]
    fn auth_token_b_and_a_tlv_round_trip() {
        let challenge = [0xaa_u8; 32];
        let mut token_b = vec![2_u8];
        push_auth_tlv(&mut token_b, 0x10, &[0x11; 32]);
        push_auth_tlv(&mut token_b, TAG_CHALLENGE, &challenge);
        let parsed = parse_auth_token_challenge(&bytes_to_hex_lower(&token_b)).expect("parse");
        assert_eq!(parsed, challenge);

        let said = local_said("9BF3F9BB", "2400005107");
        let expected_said: [u8; 32] = Sha256::digest(b"24000051079BF3F9BB").into();
        assert_eq!(said, expected_said);
        let prefix = build_auth_token_prefix(&said, &parsed);
        assert_eq!(prefix[0], 0x05);
        assert_eq!(prefix[1], TAG_SAID);
        let full_hex = finalize_auth_token_hex(&prefix, &[0xbb_u8; 256]);
        let full = hex_to_bytes(&full_hex).expect("hex");
        assert_eq!(full[0], 0x05);
        assert_eq!(full.len(), prefix.len() + 5 + 256);
        assert_eq!(full[prefix.len()], TAG_SIG);
    }

    #[test]
    fn trust_session_handles_tls_status_bind_and_auth() {
        let pk = sample_pkcs1_pubkey();
        let mut sess = TrustChannelSession::new("9BF3F9BB", "2400005107", None, true);

        let TrustStep::Reply { replies } = sess
            .handle_incoming_json(r#"{"event_name":595,"client_hello":"hi"}"#)
            .expect("tls1")
        else {
            panic!("expected reply");
        };
        assert_eq!(replies.len(), 1);
        assert!(replies[0].contains("server_done"));

        let custom_key = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
        let TrustStep::Reply { replies } = sess
            .handle_incoming_json(&format!(
                r#"{{"event_name":594,"sessionkey":"{custom_key}"}}"#
            ))
            .expect("tls3")
        else {
            panic!("expected empty reply");
        };
        assert_eq!(replies, [] as [String; 0]);
        assert_eq!(sess.session_key_hex, custom_key);

        let TrustStep::Reply { replies } = sess
            .handle_incoming_json(r#"{"event_name":578}"#)
            .expect("status unbound")
        else {
            panic!("expected reply");
        };
        let status_json: Value = serde_json::from_str(&replies[0]).expect("json");
        assert_eq!(status_json["event_name"], 577);
        assert_eq!(status_json["shared_auth_status_A"], false);
        assert!(status_json.get("pubkey_hash_A").is_none());
        assert_eq!(status_json["auth_support_A"], true);
        assert_eq!(status_json["finger_status_A"], true);
        assert_eq!(status_json["finger_strength_A"], 2);
        assert!(status_json.get("face_status_A").is_none());
        assert_eq!(status_json["remote_password_is_support"], true);

        let step_bind = sess
            .handle_incoming_json(r#"{"event_name":546,"shared_auth_id_B":"abcd"}"#)
            .expect("bind");
        assert!(matches!(step_bind, TrustStep::NeedBind { .. }));
        let bind_reply = sess.complete_bind(&pk).expect("complete bind");
        let bind_json: Value = serde_json::from_str(&bind_reply).expect("bind json");
        assert_eq!(bind_json["event_name"], 547);
        assert_eq!(bind_json["hmac"].as_str().map(str::len), Some(64));

        let TrustStep::Reply { replies } = sess
            .handle_incoming_json(r#"{"event_name":578}"#)
            .expect("status bound")
        else {
            panic!("expected reply");
        };
        let bound_json: Value = serde_json::from_str(&replies[0]).expect("json");
        assert_eq!(bound_json["shared_auth_status_A"], true);
        assert_eq!(bound_json["pubkey_hash_A"].as_str().map(str::len), Some(64));

        let mut token_b = vec![1_u8];
        push_auth_tlv(&mut token_b, TAG_CHALLENGE, &[0x55; 16]);
        let req = json!({
            "event_name": 562,
            "auth_token_B": bytes_to_hex_lower(&token_b),
        })
        .to_string();
        let TrustStep::NeedTouchIdSign {
            immediate_replies,
            prefix_bytes,
        } = sess.handle_incoming_json(&req).expect("auth req")
        else {
            panic!("expected NeedTouchIdSign");
        };
        assert_eq!(immediate_replies.len(), 1);
        assert!(immediate_replies[0].contains("flash_timestamp"));
        assert_ne!(prefix_bytes, [] as [u8; 0]);

        let auth_reply = sess.complete_auth(&[0x99; 256]).expect("complete auth");
        let auth_json: Value = serde_json::from_str(&auth_reply).expect("auth json");
        assert_eq!(auth_json["event_name"], 563);
        assert!(auth_json["auth_token_A"].as_str().is_some());
    }

    #[test]
    fn handle_incoming_json_honors_override_event_name_and_existing_key_bind() {
        let pk = sample_pkcs1_pubkey();
        let mut sess = TrustChannelSession::new("9BF3F9BB", "2400005107", Some(pk), true);

        let TrustStep::Reply { replies } = sess
            .handle_incoming_json(
                r#"{"event_name":0,"override_event_name":595,"client_hello":"hi"}"#,
            )
            .expect("override tls1")
        else {
            panic!("expected reply for override 595");
        };
        let tls_json: Value = serde_json::from_str(&replies[0]).expect("json");
        assert_eq!(tls_json["event_name"], 593);

        let TrustStep::Reply { replies } = sess
            .handle_incoming_json(r#"{"event_name":16,"override_event_name":578}"#)
            .expect("override status")
        else {
            panic!("expected reply for override 578");
        };
        let status_json: Value = serde_json::from_str(&replies[0]).expect("json");
        assert_eq!(status_json["event_name"], 577);
        assert_eq!(status_json["shared_auth_status_A"], true);

        let TrustStep::Reply { replies } = sess
            .handle_incoming_json(r#"{"event_name":546,"shared_auth_id_B":"abcd"}"#)
            .expect("direct bind with cached key")
        else {
            panic!("expected immediate bind reply when cached key exists");
        };
        let bind_json: Value = serde_json::from_str(&replies[0]).expect("json");
        assert_eq!(bind_json["event_name"], 547);
    }

    #[test]
    fn status_error_does_not_clear_pending_bind_or_auth() {
        let pk = sample_pkcs1_pubkey();
        let mut sess = TrustChannelSession::new("9BF3F9BB", "2400005107", None, true);

        let step_bind = sess
            .handle_incoming_json(r#"{"event_name":546,"shared_auth_id_B":"abcd"}"#)
            .expect("bind");
        assert!(matches!(step_bind, TrustStep::NeedBind { .. }));

        let status_err = sess.handle_incoming_json(r#"{"event_name":576,"error_code":1793}"#);
        assert!(status_err.is_err());

        let bind_reply = sess.complete_bind(&pk).expect("pending_bind preserved");
        let bind_json: Value = serde_json::from_str(&bind_reply).expect("bind json");
        assert_eq!(bind_json["event_name"], 547);

        let mut token_b = vec![1_u8];
        push_auth_tlv(&mut token_b, TAG_CHALLENGE, &[0x55; 16]);
        let req = json!({
            "event_name": 562,
            "auth_token_B": bytes_to_hex_lower(&token_b),
        })
        .to_string();
        assert!(matches!(
            sess.handle_incoming_json(&req).expect("auth"),
            TrustStep::NeedTouchIdSign { .. }
        ));

        let status_err2 = sess.handle_incoming_json(r#"{"event_name":576,"error_code":1793}"#);
        assert!(status_err2.is_err());

        let auth_reply = sess
            .complete_auth(&[0x99; 256])
            .expect("pending_auth_prefix preserved");
        let auth_json: Value = serde_json::from_str(&auth_reply).expect("auth json");
        assert_eq!(auth_json["event_name"], 563);
    }
}
