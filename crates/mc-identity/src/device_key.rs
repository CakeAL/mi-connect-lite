//! This client's own device key.
//!
//! The vendor app keeps a device keypair in the app-group keychain, under a label
//! of the form `hyperconnect.trust.private:<did>`. That key is protected by the
//! vendor's code signature and cannot be read by any other program, which is why a
//! client of our own needs a key of its own rather than the app's.
//!
//! The public half is what a peer is shown. Captured announcements carry it as a
//! 65-byte uncompressed point — `0x04` followed by the two coordinates — so that is
//! the form this module exposes.
//!
//! The private half is written to our own state file with owner-only permissions.
//! It is deliberately not in the keychain: an item there would need a stable access
//! group to survive across rebuilds, and a file we control is easier to reason
//! about, easier to delete, and cannot be read by another user account.

use std::path::{Path, PathBuf};

use p256::SecretKey;
use p256::elliptic_curve::sec1::ToEncodedPoint;

/// Length of an uncompressed point: one marker byte and two 32-byte coordinates.
pub const PUBLIC_LEN: usize = 65;

/// Marker byte that says the point is uncompressed.
pub const UNCOMPRESSED: u8 = 0x04;

/// Something went wrong with the key material.
#[derive(Debug, thiserror::Error)]
pub enum KeyError {
    /// The file could not be read or written.
    #[error("key file {path}: {source}")]
    Io {
        /// Path involved.
        path: PathBuf,
        /// Underlying error.
        source: std::io::Error,
    },
    /// The stored text was not a valid key.
    #[error("stored key is not valid scalar material")]
    Invalid,
    /// There is no key yet.
    #[error("no device key at {0}")]
    Missing(PathBuf),
}

/// A device keypair held by this client.
pub struct DeviceKey {
    secret: SecretKey,
}

impl DeviceKey {
    /// Generates a fresh keypair from the operating system's randomness.
    #[must_use]
    pub fn generate() -> Self {
        Self {
            secret: SecretKey::random(&mut rand_core::OsRng),
        }
    }

    /// Reads a keypair from its scalar bytes.
    pub fn from_scalar(bytes: &[u8]) -> Result<Self, KeyError> {
        let secret = SecretKey::from_slice(bytes).map_err(|_| KeyError::Invalid)?;
        Ok(Self { secret })
    }

    /// The scalar, used for signing and for storing.
    #[must_use]
    pub fn scalar(&self) -> Vec<u8> {
        self.secret.to_bytes().to_vec()
    }

    /// The public key as the 65-byte uncompressed point a peer expects.
    #[must_use]
    pub fn public_point(&self) -> [u8; PUBLIC_LEN] {
        let point = self.secret.public_key().to_encoded_point(false);
        let bytes = point.as_bytes();
        let mut out = [0_u8; PUBLIC_LEN];
        out.copy_from_slice(&bytes[..PUBLIC_LEN]);
        debug_assert_eq!(out[0], UNCOMPRESSED);
        out
    }

    /// A 32-byte digest of the public point.
    ///
    /// The captured reply carries one next to the key. What it is a digest *of* is
    /// not established, so this hashes the point itself and says so rather than
    /// pretending to know.
    #[must_use]
    pub fn public_digest(&self) -> [u8; 32] {
        use sha2::{Digest as _, Sha256};
        let mut hasher = Sha256::new();
        hasher.update(self.public_point());
        let digest = hasher.finalize();
        let mut out = [0_u8; 32];
        out.copy_from_slice(&digest);
        out
    }

    /// Derives the shared secret with a peer's public point.
    ///
    /// Both sides publish a 65-byte uncompressed point in their announcement, which is
    /// the shape a key agreement needs. This computes the standard ECDH result so a
    /// channel key can be derived from it without anything pre-shared — the reason it
    /// matters is that an untrusted device has no pre-shared material to fall back on.
    pub fn shared_secret(&self, peer_point: &[u8]) -> Result<[u8; 32], KeyError> {
        use p256::elliptic_curve::PublicKey;
        use p256::elliptic_curve::sec1::FromEncodedPoint;
        let point = p256::EncodedPoint::from_bytes(peer_point).map_err(|_| KeyError::Invalid)?;
        let peer = Option::<PublicKey<p256::NistP256>>::from(PublicKey::from_encoded_point(&point))
            .ok_or(KeyError::Invalid)?;
        let shared = p256::ecdh::diffie_hellman(self.secret.to_nonzero_scalar(), peer.as_affine());
        Ok(shared
            .raw_secret_bytes()
            .to_vec()
            .try_into()
            .unwrap_or([0_u8; 32]))
    }

    /// Signs `message` with ECDSA-SHA256 and returns the ASN.1 DER signature.
    pub fn sign_ecdsa_sha256_der(&self, message: &[u8]) -> Result<Vec<u8>, KeyError> {
        use p256::ecdsa::signature::Signer as _;
        let signing = p256::ecdsa::SigningKey::from(&self.secret);
        let signature: p256::ecdsa::Signature = signing.sign(message);
        Ok(signature.to_der().as_bytes().to_vec())
    }

    /// Verifies an ASN.1 DER ECDSA-SHA256 signature against a 65-byte uncompressed public point.
    pub fn verify_ecdsa_sha256_der(
        public_point: &[u8],
        message: &[u8],
        der_signature: &[u8],
    ) -> Result<(), KeyError> {
        use p256::ecdsa::signature::Verifier as _;
        let verifying = p256::ecdsa::VerifyingKey::from_sec1_bytes(public_point)
            .map_err(|_| KeyError::Invalid)?;
        let signature =
            p256::ecdsa::Signature::from_der(der_signature).map_err(|_| KeyError::Invalid)?;
        verifying
            .verify(message, &signature)
            .map_err(|_| KeyError::Invalid)
    }

    /// Loads the key from `path`, or creates and stores one when absent.
    pub fn load_or_create(path: &Path) -> Result<Self, KeyError> {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let hex = text.trim();
                let bytes = decode_hex(hex).ok_or(KeyError::Invalid)?;
                Self::from_scalar(&bytes)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let key = Self::generate();
                key.store(path)?;
                Ok(key)
            }
            Err(source) => Err(KeyError::Io {
                path: path.to_path_buf(),
                source,
            }),
        }
    }

    /// Writes the key to `path` with owner-only permissions.
    pub fn store(&self, path: &Path) -> Result<(), KeyError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| KeyError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let hex = encode_hex(&self.scalar());
        let io_error = |source| KeyError::Io {
            path: path.to_path_buf(),
            source,
        };
        std::fs::write(path, hex).map_err(io_error)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::Permissions::from_mode(0o600);
            std::fs::set_permissions(path, mode).map_err(io_error)?;
        }
        Ok(())
    }

    /// The default location: `~/.config/mcl/device.key`.
    #[must_use]
    pub fn default_path() -> PathBuf {
        let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from);
        home.join(".config").join("mcl").join("device.key")
    }
}

fn encode_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if text.is_empty() || text.len() % 2 != 0 || !text.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some(
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap_or(0))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_keys_agree_on_a_shared_secret() {
        // The property the whole key agreement rests on: the same secret from both
        // directions.
        let ours = DeviceKey::generate();
        let theirs = DeviceKey::generate();
        let mine = ours.shared_secret(&theirs.public_point()).expect("agrees");
        let packaged = DeviceKey::from_scalar(&theirs.scalar()).expect("valid scalar");
        let theirs_view = packaged
            .shared_secret(&ours.public_point())
            .expect("agrees");
        assert_eq!(mine, theirs_view);
    }

    #[test]
    fn a_point_that_is_not_on_the_curve_is_refused() {
        let key = DeviceKey::generate();
        // A well-formed length but nonsense coordinates.
        let mut bogus = [0x04_u8; 65];
        for (index, byte) in bogus[1..].iter_mut().enumerate() {
            *byte = u8::try_from(index)
                .unwrap_or(0)
                .wrapping_mul(97)
                .wrapping_add(3);
        }
        assert!(key.shared_secret(&bogus).is_err());
    }

    #[test]
    fn a_generated_key_has_the_shape_a_peer_expects() {
        let key = DeviceKey::generate();
        let point = key.public_point();
        assert_eq!(point.len(), PUBLIC_LEN);
        assert_eq!(point[0], UNCOMPRESSED);
        // Coordinates of a real point are not a run of one value.
        let distinct: std::collections::BTreeSet<u8> = point[1..].iter().copied().collect();
        assert!(distinct.len() > 40, "got {} distinct", distinct.len());
    }

    #[test]
    fn two_generated_keys_differ() {
        let first = DeviceKey::generate();
        let second = DeviceKey::generate();
        assert_ne!(first.public_point(), second.public_point());
    }

    #[test]
    fn a_key_round_trips_through_its_scalar() {
        let key = DeviceKey::generate();
        let restored = DeviceKey::from_scalar(&key.scalar()).expect("valid scalar");
        assert_eq!(key.public_point(), restored.public_point());
    }

    #[test]
    fn nonsense_scalar_material_is_refused() {
        assert!(DeviceKey::from_scalar(&[0_u8; 4]).is_err());
        assert!(DeviceKey::from_scalar(&[]).is_err());
    }

    #[test]
    fn a_key_is_created_once_and_reused_afterwards() {
        let directory = std::env::temp_dir().join("mcl-device-key-test");
        let _ = std::fs::remove_dir_all(&directory);
        let path = directory.join("device.key");

        let first = DeviceKey::load_or_create(&path).expect("creates");
        let second = DeviceKey::load_or_create(&path).expect("loads");
        assert_eq!(first.public_point(), second.public_point());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).expect("stat").permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "the key must not be world readable");
        }
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_corrupt_file_is_an_error_rather_than_a_new_key() {
        let directory = std::env::temp_dir().join("mcl-device-key-corrupt");
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("mkdir");
        let path = directory.join("device.key");
        std::fs::write(&path, "not a key").expect("write");
        assert!(DeviceKey::load_or_create(&path).is_err());
        let _ = std::fs::remove_dir_all(&directory);
    }
}
