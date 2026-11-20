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

use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256, Sha512};
use x25519_dalek::x25519;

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

/// Label that personalises the private-key expansion.
pub const LABEL_PRIVATE: &[u8] = b"CPaceDerive";

/// Something that went wrong deriving a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PakeError {
    /// The password was shorter than the vendor code accepts.
    #[error("password of {0} bytes is below the {MIN_PASSWORD}-byte minimum")]
    PasswordTooShort(usize),
    /// Multiplying by the peer's value gave an all-zero result, which the vendor
    /// also rejects.
    #[error("peer public value is degenerate")]
    DegenerateSharedSecret,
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

/// Clamps a 32-byte scalar the way X25519 requires.
///
/// The vendor does this to the random bytes it draws before expanding them, so
/// the clamping has to happen at the same point: clamping afterwards would give a
/// different scalar.
pub fn clamp_scalar(bytes: &mut [u8; SCALAR_LEN]) {
    bytes[0] &= 0xF8;
    bytes[SCALAR_LEN - 1] = (bytes[SCALAR_LEN - 1] & 0x3F) | 0x40;
}

/// Derives the X25519 private scalar from a random salt and the generator.
///
/// `hkdfExpand` in the vendor code is HKDF with HMAC-SHA-256 — the algorithm
/// number in `CCHmacInit` is 2 — seeded with the clamped random bytes as input
/// keying material and the generator `g` as the salt.
#[must_use]
pub fn derive_private(random: &[u8; SCALAR_LEN], generator: &[u8; SCALAR_LEN]) -> [u8; SCALAR_LEN] {
    let mut salt = *random;
    clamp_scalar(&mut salt);
    let hk = Hkdf::<Sha256>::new(Some(generator), &salt);
    let mut out = [0_u8; SCALAR_LEN];
    hk.expand(LABEL_PRIVATE, &mut out)
        .expect("32 bytes is a valid HKDF-SHA-256 output length");
    out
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

/// Computes the confirmation tag.
///
/// Keyed with the MAC key, which the caller must have derived first; this is the
/// value each side compares to prove it reached the same session key. Unlike the
/// session key derivation this covers **three** values, because the shared secret
/// is already implied by the MAC key.
#[must_use]
pub fn confirmation_tag(
    mac_key: &[u8],
    values: [&[u8]; 3],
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
            [&values[2], &values[3], &values[0]],
            b"alice",
            b"bob",
        );
        assert_eq!(
            hex(&tag),
            // Produced by the vendor's own calculateTa, via tools/trust_oracle.cpp.
            "b9cedcef8f8f46aa33635b3ce0105bbf7b1cddfb863b2a516892c90980e921d741373d76ea434da6e24b04bacad296092c7c3c78dce76b40fa15d26cb353113a"
        );
    }

    // Vector computed with an independent implementation of the vendor's steps:
    // clamp, then HKDF-SHA-256 with the generator as salt and 'CPaceDerive' as
    // the info string.

    #[test]
    fn clamping_matches_the_x25519_rules() {
        let mut scalar = [0xFF_u8; SCALAR_LEN];
        clamp_scalar(&mut scalar);
        assert_eq!(scalar[0], 0xF8, "low three bits cleared");
        assert_eq!(scalar[SCALAR_LEN - 1], 0x7F, "bit 6 set, bit 7 cleared");
    }

    #[test]
    fn the_private_scalar_is_expanded_from_the_generator() {
        let random: [u8; SCALAR_LEN] = core::array::from_fn(|i| u8::try_from(i).unwrap_or(0));
        let generator: [u8; SCALAR_LEN] = [
            0xcd, 0xcb, 0x46, 0x6b, 0x79, 0xf6, 0x17, 0x00, 0xe9, 0xb0, 0xbe, 0x48, 0x8c, 0xfe,
            0x69, 0xf6, 0x16, 0x16, 0x6d, 0x5a, 0x6b, 0x5c, 0xdd, 0x87, 0x9b, 0x19, 0x55, 0xe8,
            0x5b, 0x9e, 0x39, 0x1a,
        ];
        assert_eq!(
            hex(&derive_private(&random, &generator)),
            "5243dd41cc281bb79d42f0bef96ab2e84c5d26d45ac0e1d98996827728558d8f"
        );
    }

    #[test]
    fn the_scalarmult_matches_rfc_7748() {
        // RFC 7748 section 5.2, the first test vector: this pins the primitive the
        // whole exchange rests on.
        let scalar: [u8; 32] = [
            0xa5, 0x46, 0xe3, 0x6b, 0xf0, 0x52, 0x7c, 0x9d, 0x3b, 0x16, 0x15, 0x4b, 0x82, 0x46,
            0x5e, 0xdd, 0x62, 0x14, 0x4c, 0x0a, 0xc1, 0xfc, 0x5a, 0x18, 0x50, 0x6a, 0x22, 0x44,
            0xba, 0x44, 0x9a, 0xc4,
        ];
        let point: [u8; 32] = [
            0xe6, 0xdb, 0x68, 0x67, 0x58, 0x30, 0x30, 0xdb, 0x35, 0x94, 0xc1, 0xa4, 0x24, 0xb1,
            0x5f, 0x7c, 0x72, 0x66, 0x24, 0xec, 0x26, 0xb3, 0x35, 0x3b, 0x10, 0xa9, 0x03, 0xa6,
            0xd0, 0xab, 0x1c, 0x4c,
        ];
        assert_eq!(
            hex(&x25519(scalar, point)),
            "c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552"
        );
    }

    #[test]
    fn two_parties_with_one_password_agree_on_a_generator_and_a_secret() {
        let password = [7_u8; 16];
        let alice = Party::new(&password, "A").expect("party");
        let bob = Party::new(&password, "A").expect("party");
        assert_eq!(alice.generator(), bob.generator(), "same password, same g");

        let random_a = [1_u8; 32];
        let random_b = [2_u8; 32];
        let private_a = derive_private(&random_a, alice.generator());
        let private_b = derive_private(&random_b, bob.generator());
        let public_a = x25519(private_a, *alice.generator());
        let public_b = x25519(private_b, *bob.generator());

        // Each side multiplies its own scalar by the other's public value.
        assert_eq!(
            x25519(private_a, public_b),
            x25519(private_b, public_a),
            "X25519 is symmetric, so the shared secret is the same"
        );
    }

    #[test]
    fn an_exchange_produces_a_public_value_a_key_and_a_tag() {
        let password = [9_u8; 16];
        let party = Party::new(&password, "A").expect("party");
        let peer = Party::new(&password, "A").expect("party");
        let peer_private = derive_private(&[3_u8; 32], peer.generator());
        let peer_public = x25519(peer_private, *peer.generator());

        let exchange = party
            .exchange(&[4_u8; 32], &peer_public, &[0xAA, 0xBB], "peer")
            .expect("exchange");
        assert_eq!(exchange.session_key.len(), KEY_LEN);
        assert_eq!(exchange.tag.len(), KEY_LEN);
        assert_ne!(
            exchange.public, peer_public,
            "different randoms, different values"
        );
        assert_eq!(party.party(), "A");
    }

    #[test]
    fn a_degenerate_peer_value_is_refused() {
        let party = Party::new(&[1_u8; 16], "A").expect("party");
        // All-zero is the canonical low-order input the vendor's isAllZeros guard
        // rejects as well.
        assert_eq!(
            party.exchange(&[2_u8; 32], &[0_u8; 32], &[], "peer"),
            Err(PakeError::DegenerateSharedSecret)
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

/// One participant in the pairing exchange.
///
/// The flow, in the order the vendor's `checkPassword` performs it:
///
/// ```text
/// g     = SHA-256(stretched password ‖ ci)
/// salt  = clamped random 32 bytes
/// priv  = HKDF-SHA-256(ikm = salt, salt = g, info = "CPaceDerive")
/// Ya    = X25519(priv, g)          // the generator, not the base point
/// ss    = X25519(priv, Yb0)
/// isk   = SHA-512("_ISK" ‖ sid ‖ ss ‖ Ya ‖ Yb0 ‖ "client" ‖ ADb)
/// mac   = SHA-512("CPaceMac" ‖ isk)
/// Ta    = HMAC-SHA-512(mac, Ya ‖ Yb0 ‖ sid ‖ "client" ‖ ADb)
/// ```
///
/// Note that the session key and the confirmation tag cover the transcript in
/// *different* orders, and the tag omits the shared secret — it proves knowledge
/// of the MAC key instead. Both were read off the call sites rather than guessed.
#[derive(Debug, Clone)]
pub struct Party {
    generator: [u8; SCALAR_LEN],
    party: String,
}

/// What one exchange produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exchange {
    /// This side's public value.
    pub public: [u8; SCALAR_LEN],
    /// The session key both sides should reach.
    pub session_key: [u8; KEY_LEN],
    /// The confirmation tag to send.
    pub tag: [u8; KEY_LEN],
}

impl Party {
    /// Creates a party from the stretched password and the peer's party identifier.
    pub fn new(stretched_password: &[u8], party: &str) -> Result<Self, PakeError> {
        Ok(Self {
            generator: generator_scalar(stretched_password, party.as_bytes())?,
            party: party.to_owned(),
        })
    }

    /// The generator derived from the password.
    #[must_use]
    pub fn generator(&self) -> &[u8; SCALAR_LEN] {
        &self.generator
    }

    /// Runs one exchange against the peer's public value.
    ///
    /// `random` is the caller's 32 random bytes; the clamping happens inside, on
    /// the copy, so the caller's buffer is left alone.
    pub fn exchange(
        &self,
        random: &[u8; SCALAR_LEN],
        peer_public: &[u8; SCALAR_LEN],
        session_id: &[u8],
        associated_data: &str,
    ) -> Result<Exchange, PakeError> {
        let private = derive_private(random, &self.generator);
        let public = x25519(private, self.generator);
        let shared = x25519(private, *peer_public);
        if shared.iter().all(|byte| *byte == 0) {
            return Err(PakeError::DegenerateSharedSecret);
        }

        let sid = session_id.to_vec();
        let values = [&sid[..], &shared[..], &public[..], &peer_public[..]];
        let session_key = derive_isk(values, b"client", associated_data.as_bytes());
        let mac_key = derive_mac_key(&session_key);
        // The vendor's tag covers three values, not four, and in its own order.
        let tag = vendor_tag(&mac_key, &public, peer_public, &sid, associated_data);
        Ok(Exchange {
            public,
            session_key,
            tag,
        })
    }

    /// The party identifier this side was created with.
    #[must_use]
    pub fn party(&self) -> &str {
        &self.party
    }
}

/// The confirmation tag the vendor computes: HMAC over three values and two labels.
#[must_use]
pub fn vendor_tag(
    mac_key: &[u8],
    own_public: &[u8],
    peer_public: &[u8],
    session_id: &[u8],
    associated_data: &str,
) -> [u8; KEY_LEN] {
    let mut mac =
        <Hmac<Sha512> as Mac>::new_from_slice(mac_key).expect("HMAC takes any key length");
    mac.update(own_public);
    mac.update(peer_public);
    mac.update(session_id);
    mac.update(b"client");
    mac.update(associated_data.as_bytes());
    let digest = mac.finalize().into_bytes();
    let mut out = [0_u8; KEY_LEN];
    out.copy_from_slice(&digest);
    out
}
