//! AES-GCM records used by Lyra logical connections after key agreement.
//!
//! The wire carries a 12-byte nonce, ciphertext, and a 16-byte tag, with
//! empty associated data. The callers supply the negotiated AES key.

use ring::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::rand::{SecureRandom as _, SystemRandom};

use crate::device_key::DeviceKey;
use mc_proto::announce::FileKeyMaterial;

const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;

/// Public HKDF/SHA-256 salt embedded in Lyra peer key agreement and channel user keys.
pub const KEY_AGREEMENT_SALT: [u8; 32] = [
    0x5e, 0xd5, 0xa3, 0xf8, 0x36, 0xf6, 0xb5, 0x4f, 0x7b, 0x1e, 0xfa, 0xd0, 0x27, 0x14, 0xd5, 0x17,
    0x7b, 0x8a, 0x1f, 0x0f, 0x19, 0xe3, 0x69, 0xcc, 0x0b, 0xe8, 0xd9, 0x8b, 0xa6, 0x29, 0x73, 0x17,
];

/// Failure protecting or authenticating a logical connection record.
#[derive(Debug, thiserror::Error)]
pub enum RecordError {
    /// The record cannot hold a nonce and authentication tag.
    #[error("truncated protected logical record")]
    Truncated,
    /// The record did not authenticate under the negotiated key.
    #[error("logical record authentication failed")]
    Authentication,
    /// The operating system could not supply a nonce.
    #[error("failed to generate a logical record nonce")]
    Random,
    /// The peer's public point was not valid for P-256.
    #[error("invalid P-256 point in the logical key exchange")]
    PeerKey,
    /// The plaintext could not be sealed.
    #[error("failed to seal logical record")]
    Seal,
}

/// One direction of a negotiated logical connection.
pub struct RecordKey(LessSafeKey);

impl RecordKey {
    /// Generates the responder's public inputs and derives the per-link key.
    ///
    /// This signed-out exchange gives the link encryption. The transfer still
    /// requires local confirmation before opening a channel.
    pub fn respond(peer: &FileKeyMaterial) -> Result<(FileKeyMaterial, Self), RecordError> {
        let device = DeviceKey::generate();
        let shared = device
            .shared_secret(&peer.point)
            .map_err(|_| RecordError::PeerKey)?;
        let mut response = FileKeyMaterial {
            random: [0; 32],
            point: device.public_point(),
        };
        SystemRandom::new()
            .fill(&mut response.random)
            .map_err(|_| RecordError::Random)?;
        Ok((
            response,
            Self::from_agreement(&shared, &peer.random, &response.random),
        ))
    }

    /// Completes an initiator-side key agreement using the responder's public inputs.
    pub fn finish_initiator(
        local: &DeviceKey,
        initiator_random: &[u8; 32],
        responder: &FileKeyMaterial,
    ) -> Result<Self, RecordError> {
        let shared = local
            .shared_secret(&responder.point)
            .map_err(|_| RecordError::PeerKey)?;
        Ok(Self::from_agreement(
            &shared,
            initiator_random,
            &responder.random,
        ))
    }

    fn from_agreement(shared: &[u8; 32], initiator: &[u8; 32], responder: &[u8; 32]) -> Self {
        let mut context = [0; 64];
        context[..32].copy_from_slice(initiator);
        context[32..].copy_from_slice(responder);
        let mut key = [0; 32];
        let prk =
            ring::hkdf::Salt::new(ring::hkdf::HKDF_SHA256, &KEY_AGREEMENT_SALT).extract(shared);
        let info_slices = [context.as_slice()];
        prk.expand(&info_slices, ring::hkdf::HKDF_SHA256)
            .expect("valid HKDF output length")
            .fill(&mut key)
            .expect("valid HKDF fill");
        Self::new(&key)
    }

    /// Initializes the cipher with a negotiated AES-256 key.
    #[must_use]
    pub fn new(key: &[u8; 32]) -> Self {
        let key = UnboundKey::new(&aead::AES_256_GCM, key).expect("valid AES-256 key length");
        Self(LessSafeKey::new(key))
    }

    /// Returns plaintext only when the record authenticates.
    pub fn open(&self, record: &[u8]) -> Result<Vec<u8>, RecordError> {
        if record.len() < NONCE_LEN + TAG_LEN {
            return Err(RecordError::Truncated);
        }
        let (nonce, body) = record.split_at(NONCE_LEN);
        let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| RecordError::Truncated)?;
        let mut plaintext = body.to_vec();
        let length = self
            .0
            .open_in_place(nonce, Aad::empty(), &mut plaintext)
            .map_err(|_| RecordError::Authentication)?
            .len();
        plaintext.truncate(length);
        Ok(plaintext)
    }

    /// Protects a plaintext using a fresh nonce.
    pub fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, RecordError> {
        let mut nonce = [0; NONCE_LEN];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| RecordError::Random)?;
        self.seal_with_nonce(plaintext, nonce)
    }

    fn seal_with_nonce(
        &self,
        plaintext: &[u8],
        nonce: [u8; NONCE_LEN],
    ) -> Result<Vec<u8>, RecordError> {
        let mut record = Vec::with_capacity(NONCE_LEN + plaintext.len() + TAG_LEN);
        record.extend_from_slice(&nonce);
        record.extend_from_slice(plaintext);
        let tag = self
            .0
            .seal_in_place_separate_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::empty(),
                &mut record[NONCE_LEN..],
            )
            .map_err(|_| RecordError::Seal)?;
        record.extend_from_slice(tag.as_ref());
        Ok(record)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_synthetic_key_agreement_fixture() {
        let mut shared = [0; 32];
        shared[0] = 1;
        let initiator = std::array::from_fn(|i| u8::try_from(i).unwrap());
        let responder = std::array::from_fn(|i| u8::try_from(i + 32).unwrap());
        // Synthetic HKDF + AES-GCM reference vector.
        let record = [
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x25, 0x8f,
            0x64, 0x7c, 0x7c, 0x25, 0x21, 0xe4, 0x8f, 0x0c, 0x3a, 0x7c, 0x2e, 0xd8, 0xf6, 0xef,
            0x05, 0x12, 0x37, 0x3e, 0x03, 0x5c, 0x8b, 0xc4, 0x3a, 0xfb, 0x4b, 0x24, 0x11, 0x63,
            0xd7, 0x52,
        ];
        let key = RecordKey::from_agreement(&shared, &initiator, &responder);
        let mut plaintext = [0; 16];
        plaintext[0] = 0x42;
        assert_eq!(key.open(&record).unwrap(), plaintext);
        let inverse = RecordKey::from_agreement(&shared, &responder, &initiator);
        assert!(matches!(
            inverse.open(&record),
            Err(RecordError::Authentication)
        ));
    }

    #[test]
    fn matches_the_aes_256_gcm_known_answer_in_logical_wire_order() {
        let key = RecordKey::new(&[0; 32]);
        let mut record = key.seal_with_nonce(&[0; 16], [0; 12]).unwrap();
        assert_eq!(
            record[12..],
            [
                0xce, 0xa7, 0x40, 0x3d, 0x4d, 0x60, 0x6b, 0x6e, 0x07, 0x4e, 0xc5, 0xd3, 0xba, 0xf3,
                0x9d, 0x18, 0xd0, 0xd1, 0xc8, 0xa7, 0x99, 0x99, 0x6b, 0xf0, 0x26, 0x5b, 0x98, 0xb5,
                0xd4, 0x8a, 0xb9, 0x19,
            ],
        );
        assert_eq!(key.open(&record).unwrap(), [0; 16]);
        record[12] ^= 1;
        assert!(matches!(
            key.open(&record),
            Err(RecordError::Authentication)
        ));
        assert!(matches!(
            key.open(&record[..27]),
            Err(RecordError::Truncated)
        ));
    }
}
