//! Authentication of individual Express data payloads with a transfer key.
//!
//! The vendor decoder uses a 12-byte nonce, a 16-byte tag and then ciphertext.
//! It passes empty associated data to AES-GCM. The surrounding TCP record
//! header is outside this payload.

use ring::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};

const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;

/// Failure decoding an Express data payload.
#[derive(Debug, thiserror::Error)]
pub enum CryptoError {
    /// Key length unsupported by this decoder.
    #[error("expected a 16- or 32-byte AES transfer key, got {0} bytes")]
    KeyLength(usize),
    /// There are fewer bytes than the nonce and tag require.
    #[error("payload is shorter than the Express AES-GCM overhead")]
    Truncated,
    /// The key or the encrypted record failed authentication.
    #[error("Express payload authentication failed")]
    Authentication,
}

/// Decoder for data records belonging to one negotiated transfer.
pub struct PayloadDecoder(LessSafeKey);

impl PayloadDecoder {
    /// Creates a decoder with the caller's negotiated AES-GCM key.
    pub fn new(key: &[u8]) -> Result<Self, CryptoError> {
        let algorithm = match key.len() {
            16 => &aead::AES_128_GCM,
            32 => &aead::AES_256_GCM,
            length => return Err(CryptoError::KeyLength(length)),
        };
        let key = UnboundKey::new(algorithm, key).map_err(|_| CryptoError::KeyLength(key.len()))?;
        Ok(Self(LessSafeKey::new(key)))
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
