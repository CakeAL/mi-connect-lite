//! How the trust service turns a password into a PAKE key.
//!
//! `MiTrustService` is the one framework in the bundle that is not stripped, so
//! its symbol names and its call sites answer questions the rest of the stack
//! hides. The password path reads:
//!
//! ```text
//! stretchedLskfToWeaverKey(std::vector<uint8_t> const& lskf, int length)
//!     -> personalizedHash(build("weaver-key"), lskf)
//! ```
//!
//! and `personalizedHash(label, data)` is three `CommonCrypto` calls, which the
//! imports pin down exactly:
//!
//! ```text
//! CC_SHA512_Update(ctx, label padded with zeros to 128 bytes, 128)
//! CC_SHA512_Update(ctx, data, data.len)
//! CC_SHA512_Final(out, ctx)      // first 32 bytes are kept
//! ```
//!
//! So the derivation is
//!
//! ```text
//! weaver_key = SHA-512("weaver-key" ++ 112 zero bytes ++ lskf)[0..32]
//! ```
//!
//! truncated to the requested length — **16 bytes** where `checkPassword` uses it.
//!
//! `LSKF` is the lock-screen knowledge factor: the phone's PIN, pattern or
//! password. Other strings in the same framework name it: `locksetting_password_type`,
//! `remote_password_is_support`, and the event `REPASS_PAKE1`, which is the PAKE
//! step this key feeds. That is also why the Mac side never stores the password
//! itself: it keeps a salt and a verifier, and the exchange proves knowledge
//! without revealing it.
//!
//! Implementing this does **not** by itself unlock a transfer — the password is
//! still the user's — but it is the missing piece for a client that participates
//! in its own pairing instead of trying to read the vendor's store.

use sha2::{Digest, Sha512};

/// The label this stack personalises its hash with.
pub const LABEL: &[u8] = b"weaver-key";

/// The label is zero-padded to this many bytes before hashing.
pub const LABEL_BLOCK: usize = 128;

/// How many bytes of the digest are kept.
pub const DIGEST_LEN: usize = 32;

/// Length `checkPassword` asks for.
pub const CHECK_PASSWORD_LEN: usize = 16;

/// The personalising hash: `SHA-512(label padded to 128 bytes ++ data)[0..32]`.
#[must_use]
pub fn personalized_hash(label: &[u8], data: &[u8]) -> [u8; DIGEST_LEN] {
    let mut hasher = Sha512::new();
    let mut block = [0_u8; LABEL_BLOCK];
    let take = label.len().min(LABEL_BLOCK);
    block[..take].copy_from_slice(&label[..take]);
    hasher.update(block);
    hasher.update(data);
    let digest = hasher.finalize();

    let mut out = [0_u8; DIGEST_LEN];
    out.copy_from_slice(&digest[..DIGEST_LEN]);
    out
}

/// Derives a weaver key of `length` bytes from a lock-screen password.
///
/// `length` is clamped to the digest size, which is what the caller can actually
/// take; asking for more would silently produce a short key.
#[must_use]
pub fn weaver_key(lskf: &[u8], length: usize) -> Vec<u8> {
    let full = personalized_hash(LABEL, lskf);
    full[..length.min(DIGEST_LEN)].to_vec()
}

/// The weaver key `checkPassword` derives.
#[must_use]
pub fn check_password_key(lskf: &[u8]) -> Vec<u8> {
    weaver_key(lskf, CHECK_PASSWORD_LEN)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::fmt::Write as _;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().fold(String::new(), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
    }

    // Vectors computed with an independent implementation:
    //   sha512(b"weaver-key" + b"\x00" * 112 + lskf)[:32]

    #[test]
    fn the_personalised_hash_matches_the_derivation() {
        assert_eq!(
            hex(&personalized_hash(LABEL, b"1234")),
            "092583c49943ce11cd599375da19a6ff14c345b037a773977b7bec994ea10cec"
        );
        assert_eq!(
            hex(&personalized_hash(LABEL, b"correct horse")),
            "fb64066bf3c49c2474f0cc64de49f8020566c85fe6aaab4884e794a212119854"
        );
        // An empty password still hashes the padded label, not the label alone.
        assert_eq!(
            hex(&personalized_hash(LABEL, b"")),
            "93d5359ae6f7ad34b15c79e1e6b6e5e14ae08f135e180b116729ba1ec77f5c14"
        );
    }

    #[test]
    fn check_password_takes_sixteen_bytes() {
        let key = check_password_key(b"1234");
        assert_eq!(key.len(), CHECK_PASSWORD_LEN);
        assert_eq!(
            hex(&key),
            "092583c49943ce11cd599375da19a6ff",
            "a prefix of the digest"
        );
    }

    #[test]
    fn a_longer_request_is_clamped_to_the_digest() {
        assert_eq!(weaver_key(b"1234", 64).len(), DIGEST_LEN);
    }

    #[test]
    fn the_padding_block_is_part_of_the_hash() {
        // The label is padded to a fixed block, so two labels that differ only by
        // trailing zero bytes hash the same. That follows from the construction
        // rather than being a bug here, and it is worth stating because it means
        // the label is not unambiguously framed.
        assert_eq!(
            personalized_hash(b"a", b"x"),
            personalized_hash(b"a\x00", b"x")
        );
        // Different label content still changes the result.
        assert_ne!(personalized_hash(b"a", b"x"), personalized_hash(b"b", b"x"));
    }

    #[test]
    fn labels_longer_than_the_block_are_truncated_not_rejected() {
        let long_label = vec![b'z'; LABEL_BLOCK + 10];
        let truncated = vec![b'z'; LABEL_BLOCK];
        assert_eq!(
            personalized_hash(&long_label, b"x"),
            personalized_hash(&truncated, b"x")
        );
    }
}
