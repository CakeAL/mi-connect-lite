//! Authentication of individual Express data payloads with a transfer key.
//!
//! The vendor decoder uses a 12-byte nonce, a 16-byte tag and then ciphertext.
//! It passes empty associated data to AES-GCM. The surrounding TCP record
//! header is outside this payload.

use std::sync::Arc;

use ring::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::rand::{SecureRandom as _, SystemRandom};

use crate::ingress::PREFIX_LEN;

const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;

/// Failure decoding or encoding an Express data payload.
#[derive(Debug, thiserror::Error)]
pub enum CryptoError {
    /// Key length unsupported by this cipher.
    #[error("expected a 16- or 32-byte AES transfer key, got {0} bytes")]
    KeyLength(usize),
    /// There are fewer bytes than the nonce and tag require.
    #[error("payload is shorter than the Express AES-GCM overhead")]
    Truncated,
    /// The key or the encrypted record failed authentication.
    #[error("Express payload authentication failed")]
    Authentication,
    /// Random nonce generation or sealing failed.
    #[error("Express payload encryption failed")]
    Encryption,
}

/// Decoder for data records belonging to one negotiated transfer.
#[derive(Clone)]
pub struct PayloadDecoder(Arc<LessSafeKey>);

impl PayloadDecoder {
    /// Creates a decoder with the caller's negotiated AES-GCM key.
    pub fn new(key: &[u8]) -> Result<Self, CryptoError> {
        let algorithm = algorithm_for(key)?;
        let key = UnboundKey::new(algorithm, key).map_err(|_| CryptoError::KeyLength(key.len()))?;
        Ok(Self(Arc::new(LessSafeKey::new(key))))
    }

    /// Returns an authenticated plaintext record payload.
    pub fn decode(&self, payload: &[u8]) -> Result<Vec<u8>, CryptoError> {
        if payload.len() < NONCE_LEN + TAG_LEN {
            return Err(CryptoError::Truncated);
        }

        let (nonce, body) = payload.split_at(NONCE_LEN);
        let (tag, ciphertext) = body.split_at(TAG_LEN);
        let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| CryptoError::Truncated)?;
        // ring expects the tag after the ciphertext.
        let mut plaintext = Vec::with_capacity(body.len());
        plaintext.extend_from_slice(ciphertext);
        plaintext.extend_from_slice(tag);
        let len = self
            .0
            .open_in_place(nonce, Aad::empty(), &mut plaintext)
            .map_err(|_| CryptoError::Authentication)?
            .len();
        plaintext.truncate(len);
        Ok(plaintext)
    }
}

/// Encoder for data records belonging to one negotiated transfer.
#[derive(Clone)]
pub struct PayloadEncoder(Arc<LessSafeKey>);

impl PayloadEncoder {
    /// Creates an encoder with the caller's negotiated AES-GCM key.
    pub fn new(key: &[u8]) -> Result<Self, CryptoError> {
        let algorithm = algorithm_for(key)?;
        let key = UnboundKey::new(algorithm, key).map_err(|_| CryptoError::KeyLength(key.len()))?;
        Ok(Self(Arc::new(LessSafeKey::new(key))))
    }

    /// Encrypts `plaintext` into `nonce(12) || tag(16) || ciphertext`.
    pub fn encode(&self, plaintext: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let mut nonce_bytes = [0_u8; NONCE_LEN];
        SystemRandom::new()
            .fill(&mut nonce_bytes)
            .map_err(|_| CryptoError::Encryption)?;
        let nonce = Nonce::assume_unique_for_key(nonce_bytes);
        let mut ciphertext = plaintext.to_vec();
        let tag = self
            .0
            .seal_in_place_separate_tag(nonce, Aad::empty(), &mut ciphertext)
            .map_err(|_| CryptoError::Encryption)?;

        let mut payload = Vec::with_capacity(NONCE_LEN + TAG_LEN + ciphertext.len());
        payload.extend_from_slice(&nonce_bytes);
        payload.extend_from_slice(tag.as_ref());
        payload.extend_from_slice(&ciphertext);
        Ok(payload)
    }

    /// Encrypts `plaintext` and prepends the 10-byte Express TCP record header.
    pub fn encode_record(&self, plaintext: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let payload = self.encode(plaintext)?;
        let length = u32::try_from(payload.len()).map_err(|_| CryptoError::Encryption)?;
        let mut record = Vec::with_capacity(PREFIX_LEN + 4 + payload.len());
        record.extend_from_slice(&[0_u8; PREFIX_LEN]);
        record.extend_from_slice(&length.to_be_bytes());
        record.extend_from_slice(&payload);
        Ok(record)
    }
}

fn algorithm_for(key: &[u8]) -> Result<&'static aead::Algorithm, CryptoError> {
    match key.len() {
        16 => Ok(&aead::AES_128_GCM),
        32 => Ok(&aead::AES_256_GCM),
        length => Err(CryptoError::KeyLength(length)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_the_aes_gcm_zero_block_vector_in_express_order() {
        let decoder = PayloadDecoder::new(&[0; 16]).unwrap();
        let mut payload = [0; 44];
        payload[12..28].copy_from_slice(&[
            0xab, 0x6e, 0x47, 0xd4, 0x2c, 0xec, 0x13, 0xbd, 0xf5, 0x3a, 0x67, 0xb2, 0x12, 0x57,
            0xbd, 0xdf,
        ]);
        payload[28..].copy_from_slice(&[
            0x03, 0x88, 0xda, 0xce, 0x60, 0xb6, 0xa3, 0x92, 0xf3, 0x28, 0xc2, 0xb9, 0x71, 0xb2,
            0xfe, 0x78,
        ]);
        assert_eq!(decoder.decode(&payload).unwrap(), [0; 16]);
        payload[12] ^= 1;
        assert!(matches!(
            decoder.decode(&payload),
            Err(CryptoError::Authentication)
        ));
    }
}
