//! The hash half of the pairing PAKE.
//!
//! `MiTrustService` is not stripped, so the four functions that make up the key
//! schedule can be read off the binary and cross-checked against the `CPace`
//! specification they turn out to implement. The labels are the spec's own:
//! `_ISK` and `CPaceMac`, both read straight out of `__const`.
//!
//! | function | construction |
//! | --- | --- |
//! | `computeGValue(pw, label)` | `SHA-256(pw ‖ label)`, 32 bytes, needs `pw ≥ 16` |
//! | `deriveISK(v0..v3, a, b)` | `SHA-512("_ISK" ‖ v0 ‖ v1 ‖ v2 ‖ v3 ‖ a ‖ b)`, 64 bytes |
//! | `deriveMacKey(isk)` | `SHA-512("CPaceMac" ‖ isk)`, 64 bytes |
//! | `calculateTa(v0..v3, a, b)` | `HMAC-SHA-512(mac_key, v0 ‖ … ‖ v3 ‖ a ‖ b)`, 64 bytes |
//!
//! Every call site starts with `sodium_init`: the surrounding key exchange is
//! X25519 through libsodium, and `calculateX25519SharedSecret` rejects a 32-byte
//! peer value that has the wrong length or multiplies to all zeros.
//!
//! What is **not** here is the transcript: which four values and which two labels
//! the caller passes in. Those are chosen by the state machine that drives the
//! exchange, and guessing them would produce a key that never matches the peer.
//! This module therefore implements the parts that are fixed and testable, and
//! takes the transcript as arguments.

use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256, Sha512};

/// Label prefixed to the session key derivation.
pub const LABEL_ISK: &[u8] = b"_ISK";

/// Label prefixed to the MAC key derivation.
pub const LABEL_MAC: &[u8] = b"CPaceMac";

/// Length of the generator scalar, and of an X25519 scalar.
pub const SCALAR_LEN: usize = 32;

/// Length of the session key and of the MAC key.
pub const KEY_LEN: usize = 64;

/// Shortest password `computeGValue` accepts before it throws.
pub const MIN_PASSWORD: usize = 16;

/// Something that went wrong deriving a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PakeError {
    /// The password was shorter than the vendor code accepts.
    #[error("password of {0} bytes is below the {MIN_PASSWORD}-byte minimum")]
    PasswordTooShort(usize),
}

/// Derives the generator scalar from a stretched password.
///
/// The vendor refuses anything under 16 bytes, which is exactly the length the
/// weaver key is truncated to, so the two are meant to be used together.
pub fn generator_scalar(password: &[u8], label: &[u8]) -> Result<[u8; SCALAR_LEN], PakeError> {
    if password.len() < MIN_PASSWORD {
        return Err(PakeError::PasswordTooShort(password.len()));
    }
    let mut hasher = Sha256::new();
    hasher.update(password);
    hasher.update(label);
    let digest = hasher.finalize();
    let mut out = [0_u8; SCALAR_LEN];
    out.copy_from_slice(&digest);
    Ok(out)
}

/// Derives the session key from the transcript.
///
/// The four values are the peer's and this side's public keys and the exchange's
/// shared values, in the order the caller supplies; the two labels are the
/// channel binding strings.
#[must_use]
pub fn derive_isk(values: [&[u8]; 4], label_a: &[u8], label_b: &[u8]) -> [u8; KEY_LEN] {
    let mut hasher = Sha512::new();
    hasher.update(LABEL_ISK);
    for value in values {
        hasher.update(value);
    }
    hasher.update(label_a);
    hasher.update(label_b);
    let digest = hasher.finalize();
    let mut out = [0_u8; KEY_LEN];
    out.copy_from_slice(&digest);
    out
}

/// Derives the MAC key from the session key.
#[must_use]
pub fn derive_mac_key(isk: &[u8]) -> [u8; KEY_LEN] {
    let mut hasher = Sha512::new();
    hasher.update(LABEL_MAC);
    hasher.update(isk);
    let digest = hasher.finalize();
    let mut out = [0_u8; KEY_LEN];
    out.copy_from_slice(&digest);
    out
}

/// Computes the confirmation tag over the same transcript.
///
/// Keyed with the MAC key, which the caller must have derived first; this is the
/// value each side compares to prove it reached the same session key.
#[must_use]
pub fn confirmation_tag(
    mac_key: &[u8],
    values: [&[u8]; 4],
    label_a: &[u8],
    label_b: &[u8],
) -> [u8; KEY_LEN] {
    let mut mac =
        <Hmac<Sha512> as Mac>::new_from_slice(mac_key).expect("HMAC takes any key length");
    for value in values {
        mac.update(value);
    }
    mac.update(label_a);
    mac.update(label_b);
    let digest = mac.finalize().into_bytes();
    let mut out = [0_u8; KEY_LEN];
    out.copy_from_slice(&digest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        use std::fmt::Write as _;
        bytes.iter().fold(String::new(), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
    }

    /// The transcript the vectors below were computed with.
    fn values() -> [Vec<u8>; 4] {
        vec![
            vec![
                0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
                0xee, 0xff,
            ],
            vec![0_u8; 32],
            vec![0x01; 32],
            vec![0x02; 32],
        ]
        .try_into()
        .expect("four values")
    }

    // Vectors computed with an independent implementation of the same four
    // constructions, taken from the labels in the binary.

    #[test]
    fn the_generator_scalar_is_sha256_of_password_and_label() {
        let password: Vec<u8> = (0_u8..16).collect();
        let scalar = generator_scalar(&password, b"CPace25519").expect("long enough");
        assert_eq!(
            hex(&scalar),
            "cdcb466b79f61700e9b0be488cfe69f616166d5a6b5cdd879b1955e85b9e391a"
        );
    }

    #[test]
    fn a_short_password_is_refused_like_the_vendor_does() {
        assert_eq!(
            generator_scalar(b"1234", b"CPace25519"),
            Err(PakeError::PasswordTooShort(4))
        );
        // Exactly sixteen is accepted.
        assert!(generator_scalar(&[0_u8; 16], b"x").is_ok());
    }

    #[test]
    fn the_session_key_starts_with_its_label() {
        let values = values();
        let isk = derive_isk(
            [&values[0], &values[1], &values[2], &values[3]],
            b"alice",
            b"bob",
        );
        assert_eq!(
            hex(&isk),
            "d86bd5a9af12f29d5703d5a3ef929e60ae264b709296a2a902b01726e52b95a366a689fb0c0f3829022db54dd625d9f53d9a33662e8a6d5248a6e18ed05152a4"
        );
    }

    #[test]
    fn the_mac_key_is_derived_from_the_session_key() {
        let values = values();
        let isk = derive_isk(
            [&values[0], &values[1], &values[2], &values[3]],
            b"alice",
            b"bob",
        );
        assert_eq!(
            hex(&derive_mac_key(&isk)),
            "1efdde9f1147d4da2a75c4a12c3c5e3693b28ed544224e41f37765b06a4cd2ee08155551e09bf116995e72eb19d9637274ba2d035b86228631540efc313b8a3e"
        );
    }

    #[test]
    fn the_confirmation_tag_covers_the_whole_transcript() {
        let values = values();
        let isk = derive_isk(
            [&values[0], &values[1], &values[2], &values[3]],
            b"alice",
            b"bob",
        );
        let mac_key = derive_mac_key(&isk);
        let tag = confirmation_tag(
            &mac_key,
            [&values[0], &values[1], &values[2], &values[3]],
            b"alice",
            b"bob",
        );
        assert_eq!(
            hex(&tag),
            "88dd08179aa2452233c6e8f5d5a90ef90f92f2aebc73d1446ec2b4ad55f0a6c1f9fd91e120c4e3630dd892351537fd3531121cf89cb653c6c7c09727cde4f156"
        );
    }

    #[test]
    fn every_transcript_input_changes_the_result() {
        let values = values();
        let base = derive_isk(
            [&values[0], &values[1], &values[2], &values[3]],
            b"alice",
            b"bob",
        );
        let other = derive_isk(
            [&values[0], &values[1], &values[2], &values[3]],
            b"alice",
            b"carol",
        );
        assert_ne!(base, other, "the second label is part of the transcript");
        // Swapping two values must not collide either, which is why the values
        // are hashed in a fixed order rather than sorted.
        let swapped = derive_isk(
            [&values[1], &values[0], &values[2], &values[3]],
            b"alice",
            b"bob",
        );
        assert_ne!(base, swapped);
    }
}
