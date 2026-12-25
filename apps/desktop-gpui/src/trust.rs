//! Windows Hello biometric verification + CNG RSA-2048 trust key store for
//! `MiTrustService` cross-device remote unlock.
//!
//! Mirrors macOS's `TrustKeyStore`:
//! - Generates and persists an independent RSA-2048 key pair under
//!   `%APPDATA%\mcl\trust_rsa.key` (using Windows CNG `BCRYPT_RSAFULLPRIVATE_BLOB`).
//! - Exports the exact 270-byte PKCS#1 `RSAPublicKey` DER expected by
//!   `mc_identity::trust` (`BIND_PUBKEY_TLV_TAG`).
//! - Gates unlock signing (`auth`) behind WinRT `UserConsentVerifier`
//!   (Windows Hello fingerprint / face / PIN) before producing the 256-byte
//!   RSA PKCS#1 v1.5 SHA-256 signature.

#![allow(unsafe_code)]

use std::path::{Path, PathBuf};

use mc_identity::trust::{bytes_to_hex_lower, hex_to_bytes};
use sha2::{Digest, Sha256};
use windows::Win32::Security::Cryptography::{
    BCRYPT_ALG_HANDLE, BCRYPT_KEY_HANDLE, BCRYPT_PAD_PKCS1, BCRYPT_PKCS1_PADDING_INFO,
    BCRYPT_RSA_ALGORITHM, BCRYPT_RSAFULLPRIVATE_BLOB, BCRYPT_RSAKEY_BLOB, BCRYPT_RSAPUBLIC_BLOB,
    BCRYPT_SHA256_ALGORITHM, BCryptCloseAlgorithmProvider, BCryptDestroyKey, BCryptExportKey,
    BCryptFinalizeKeyPair, BCryptGenerateKeyPair, BCryptImportKeyPair, BCryptOpenAlgorithmProvider,
    BCryptSignHash,
};

/// Result of handling a `MiTrustService` bind or auth request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustOutcome {
    /// Whether key generation or biometric signing succeeded.
    pub ok: bool,
    /// Lowercase hex 270B RSA pubkey (`bind`) or 256B RSA signature (`auth`).
    pub data_hex: String,
    /// Protocol error code when `ok == false` (`2` = user cancelled / unavailable).
    pub error_code: i32,
}

/// Default storage path for the Windows CNG RSA-2048 trust key (`%APPDATA%\mcl\trust_rsa.key`).
#[must_use]
pub fn default_key_path() -> PathBuf {
    mc_daemon::config::Config::default_path().with_file_name("trust_rsa.key")
}

/// Returns whether Windows Hello (`UserConsentVerifier`) is available on this device.
#[must_use]
pub fn is_windows_hello_available() -> bool {
    use windows::Security::Credentials::UI::{
        UserConsentVerifier, UserConsentVerifierAvailability,
    };
    let Ok(op) = UserConsentVerifier::CheckAvailabilityAsync() else {
        return false;
    };
    matches!(op.join(), Ok(UserConsentVerifierAvailability::Available))
}

/// Prompts the user via Windows Hello (fingerprint / face / PIN).
fn verify_windows_hello(message: &str) -> bool {
    use windows::Security::Credentials::UI::{UserConsentVerificationResult, UserConsentVerifier};
    use windows::core::HSTRING;

    let Ok(op) = UserConsentVerifier::RequestVerificationAsync(&HSTRING::from(message)) else {
        return false;
    };
    matches!(op.join(), Ok(UserConsentVerificationResult::Verified))
}

/// Loads the cached 270-byte PKCS#1 RSAPublicKey DER if a trust key already exists.
#[must_use]
pub fn load_public_key_pkcs1(path: &Path) -> Option<Vec<u8>> {
    let blob = std::fs::read(path).ok()?;
    pkcs1_public_key_from_bcrypt_blob(&blob)
}

/// Loads the cached 270-byte PKCS#1 RSAPublicKey as lowercase hex, if bound.
#[must_use]
pub fn load_public_key_hex(path: &Path) -> Option<String> {
    load_public_key_pkcs1(path).map(|bytes| bytes_to_hex_lower(&bytes))
}

/// Deletes the persisted RSA trust key so the next unlock re-binds cleanly.
pub fn reset_key(path: &Path) {
    let _ = std::fs::remove_file(path);
}

/// Generates a fresh RSA-2048 CNG key pair, writes `BCRYPT_RSAFULLPRIVATE_BLOB` to `path`,
/// and returns its 270-byte PKCS#1 RSAPublicKey DER.
pub fn generate_or_load_key(path: &Path) -> Result<Vec<u8>, String> {
    if let Some(existing) = load_public_key_pkcs1(path) {
        return Ok(existing);
    }
    let (priv_blob, pub_blob) = generate_rsa2048_cng_blobs()?;
    let pkcs1 = pkcs1_public_key_from_bcrypt_blob(&pub_blob)
        .ok_or_else(|| "无法编码 270 字节 RSA 公钥".to_owned())?;
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(path, &priv_blob).map_err(|err| format!("保存解锁密钥失败：{err}"))?;
    Ok(pkcs1)
}

/// Signs `payload` with RSA PKCS#1 v1.5 SHA-256 using the persisted CNG private key.
pub fn sign_pkcs1_sha256(path: &Path, payload: &[u8]) -> Result<Vec<u8>, String> {
    let blob = std::fs::read(path).map_err(|err| format!("读取解锁密钥失败：{err}"))?;
    let digest = Sha256::digest(payload);
    sign_digest_cng(&blob, &digest)
}

/// Handles a `MiTrustService` `"bind"` or `"auth"` request (call off the UI thread).
#[must_use]
pub fn handle_request(
    path: &Path,
    operation: &str,
    payload_hex: &str,
    enabled: bool,
) -> TrustOutcome {
    match operation {
        "bind" => {
            if !enabled || !verify_windows_hello("验证身份以绑定小米手机跨端解锁") {
                return TrustOutcome {
                    ok: false,
                    data_hex: String::new(),
                    error_code: 2,
                };
            }
            match generate_or_load_key(path) {
                Ok(pubkey) => TrustOutcome {
                    ok: true,
                    data_hex: bytes_to_hex_lower(&pubkey),
                    error_code: 0,
                },
                Err(_) => TrustOutcome {
                    ok: false,
                    data_hex: String::new(),
                    error_code: 1,
                },
            }
        }
        "auth" => {
            let Ok(payload) = hex_to_bytes(payload_hex) else {
                return TrustOutcome {
                    ok: false,
                    data_hex: String::new(),
                    error_code: 1,
                };
            };
            if !enabled || !verify_windows_hello("使用 Windows Hello 解锁小米手机") {
                return TrustOutcome {
                    ok: false,
                    data_hex: String::new(),
                    error_code: 2,
                };
            }
            match sign_pkcs1_sha256(path, &payload) {
                Ok(sig) => TrustOutcome {
                    ok: true,
                    data_hex: bytes_to_hex_lower(&sig),
                    error_code: 0,
                },
                Err(_) => TrustOutcome {
                    ok: false,
                    data_hex: String::new(),
                    error_code: 1,
                },
            }
        }
        _ => TrustOutcome {
            ok: false,
            data_hex: String::new(),
            error_code: 1,
        },
    }
}

struct AlgGuard(BCRYPT_ALG_HANDLE);
impl Drop for AlgGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = BCryptCloseAlgorithmProvider(self.0, 0);
        }
    }
}

struct KeyGuard(BCRYPT_KEY_HANDLE);
impl Drop for KeyGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = BCryptDestroyKey(self.0);
        }
    }
}

fn generate_rsa2048_cng_blobs() -> Result<(Vec<u8>, Vec<u8>), String> {
    unsafe {
        let mut alg = BCRYPT_ALG_HANDLE::default();
        BCryptOpenAlgorithmProvider(
            &mut alg,
            BCRYPT_RSA_ALGORITHM,
            None,
            windows::Win32::Security::Cryptography::BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0),
        )
        .ok()
        .map_err(|e| format!("BCryptOpenAlgorithmProvider: {e}"))?;
        let _alg_guard = AlgGuard(alg);

        let mut key = BCRYPT_KEY_HANDLE::default();
        BCryptGenerateKeyPair(alg, &mut key, 2048, 0)
            .ok()
            .map_err(|e| format!("BCryptGenerateKeyPair: {e}"))?;
        let _key_guard = KeyGuard(key);

        BCryptFinalizeKeyPair(key, 0)
            .ok()
            .map_err(|e| format!("BCryptFinalizeKeyPair: {e}"))?;

        let priv_blob = export_bcrypt_blob(key, BCRYPT_RSAFULLPRIVATE_BLOB)?;
        let pub_blob = export_bcrypt_blob(key, BCRYPT_RSAPUBLIC_BLOB)?;
        Ok((priv_blob, pub_blob))
    }
}

unsafe fn export_bcrypt_blob(
    key: BCRYPT_KEY_HANDLE,
    blob_type: windows::core::PCWSTR,
) -> Result<Vec<u8>, String> {
    unsafe {
        let mut len = 0_u32;
        BCryptExportKey(key, None, blob_type, None, &mut len, 0)
            .ok()
            .map_err(|e| format!("BCryptExportKey(size): {e}"))?;
        let mut buf = vec![0_u8; len as usize];
        BCryptExportKey(key, None, blob_type, Some(&mut buf), &mut len, 0)
            .ok()
            .map_err(|e| format!("BCryptExportKey: {e}"))?;
        buf.truncate(len as usize);
        Ok(buf)
    }
}

fn sign_digest_cng(priv_blob: &[u8], sha256_digest: &[u8]) -> Result<Vec<u8>, String> {
    unsafe {
        let mut alg = BCRYPT_ALG_HANDLE::default();
        BCryptOpenAlgorithmProvider(
            &mut alg,
            BCRYPT_RSA_ALGORITHM,
            None,
            windows::Win32::Security::Cryptography::BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0),
        )
        .ok()
        .map_err(|e| format!("BCryptOpenAlgorithmProvider: {e}"))?;
        let _alg_guard = AlgGuard(alg);

        let mut key = BCRYPT_KEY_HANDLE::default();
        BCryptImportKeyPair(
            alg,
            None,
            BCRYPT_RSAFULLPRIVATE_BLOB,
            &mut key,
            priv_blob,
            0,
        )
        .ok()
        .map_err(|e| format!("BCryptImportKeyPair: {e}"))?;
        let _key_guard = KeyGuard(key);

        let padding = BCRYPT_PKCS1_PADDING_INFO {
            pszAlgId: BCRYPT_SHA256_ALGORITHM,
        };
        let mut sig_len = 0_u32;
        BCryptSignHash(
            key,
            Some((&padding as *const BCRYPT_PKCS1_PADDING_INFO).cast()),
            sha256_digest,
            None,
            &mut sig_len,
            BCRYPT_PAD_PKCS1,
        )
        .ok()
        .map_err(|e| format!("BCryptSignHash(size): {e}"))?;
        let mut sig = vec![0_u8; sig_len as usize];
        BCryptSignHash(
            key,
            Some((&padding as *const BCRYPT_PKCS1_PADDING_INFO).cast()),
            sha256_digest,
            Some(&mut sig),
            &mut sig_len,
            BCRYPT_PAD_PKCS1,
        )
        .ok()
        .map_err(|e| format!("BCryptSignHash: {e}"))?;
        sig.truncate(sig_len as usize);
        Ok(sig)
    }
}

/// Extracts `(modulus, exponent)` from a `BCRYPT_RSAKEY_BLOB` (public or full-private)
/// and DER-encodes it as a PKCS#1 `RSAPublicKey` (270 bytes for RSA-2048, e=65537).
fn pkcs1_public_key_from_bcrypt_blob(blob: &[u8]) -> Option<Vec<u8>> {
    let header_size = std::mem::size_of::<BCRYPT_RSAKEY_BLOB>();
    if blob.len() < header_size {
        return None;
    }
    let header = unsafe { std::ptr::read_unaligned(blob.as_ptr().cast::<BCRYPT_RSAKEY_BLOB>()) };
    let exp_len = header.cbPublicExp as usize;
    let mod_len = header.cbModulus as usize;
    if exp_len == 0 || mod_len == 0 || blob.len() < header_size + exp_len + mod_len {
        return None;
    }
    let exp = &blob[header_size..header_size + exp_len];
    let modulus = &blob[header_size + exp_len..header_size + exp_len + mod_len];
    Some(encode_pkcs1_rsa_public_key(modulus, exp))
}

fn encode_der_len(len: usize, out: &mut Vec<u8>) {
    if len < 0x80 {
        out.push(len as u8);
    } else if len <= 0xFF {
        out.push(0x81);
        out.push(len as u8);
    } else {
        out.push(0x82);
        out.push((len >> 8) as u8);
        out.push((len & 0xFF) as u8);
    }
}

fn encode_der_integer(bytes: &[u8], out: &mut Vec<u8>) {
    let trimmed = bytes
        .iter()
        .position(|&b| b != 0)
        .map_or(&bytes[bytes.len().saturating_sub(1)..], |pos| &bytes[pos..]);
    let needs_zero = trimmed.first().is_some_and(|&b| b & 0x80 != 0);
    out.push(0x02);
    encode_der_len(trimmed.len() + usize::from(needs_zero), out);
    if needs_zero {
        out.push(0x00);
    }
    out.extend_from_slice(trimmed);
}

fn encode_pkcs1_rsa_public_key(modulus: &[u8], exponent: &[u8]) -> Vec<u8> {
    let mut inner = Vec::with_capacity(modulus.len() + exponent.len() + 16);
    encode_der_integer(modulus, &mut inner);
    encode_der_integer(exponent, &mut inner);
    let mut seq = Vec::with_capacity(inner.len() + 4);
    seq.push(0x30);
    encode_der_len(inner.len(), &mut seq);
    seq.extend_from_slice(&inner);
    seq
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_270b_pkcs1_key_and_signs_256b_pkcs1_sha256() {
        let dir = std::env::temp_dir().join(format!(
            "mcl-trust-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let path = dir.join("trust_rsa.key");
        let pubkey = generate_or_load_key(&path).expect("generate rsa key");
        assert_eq!(
            pubkey.len(),
            270,
            "RSA-2048 PKCS#1 RSAPublicKey DER is 270B"
        );
        assert_eq!(
            load_public_key_pkcs1(&path).as_deref(),
            Some(pubkey.as_slice())
        );

        let sig = sign_pkcs1_sha256(&path, b"challenge-prefix").expect("sign challenge");
        assert_eq!(sig.len(), 256, "RSA-2048 signature is 256 bytes");

        // A disabled preference must reject even a request with an existing key.
        for operation in ["bind", "auth"] {
            let denied = handle_request(&path, operation, "6368616c6c656e6765", false);
            assert!(!denied.ok && denied.data_hex.is_empty());
            assert_eq!(denied.error_code, 2);
        }

        reset_key(&path);
        assert!(load_public_key_pkcs1(&path).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
