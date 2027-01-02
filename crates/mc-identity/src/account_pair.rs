//! Same-account mutual authentication (`AccountPairHandshake`, `trust_level = 10`).
//!
//! Implements the four-message certificate-authenticated ECDH handshake for
//! same-account mutual authentication:
//!
//! 1. **`ClientNotify`** (`type = 1`): initiator sends ephemeral P-256 public key + 32B `client_random`.
//! 2. **`ServerNotify`** (`type = 2`): responder generates ephemeral P-256 keypair + 32B `server_random`,
//!    computes `ecdh_secret = ECDH(client_pub, server_priv)`, signs `server_pub || client_pub` with its
//!    enrolled `Cert3` private key, wraps `(cert3_pem, signature)` in `AccountCredMessage`, encrypts it
//!    with `AES-256-GCM(ecdh_secret)`, and replies.
//! 3. **`ClientFinished`** (`type = 3`): initiator computes `ecdh_secret`, decrypts and verifies server's
//!    `AccountCredMessage` (matching CN account hash + ECDSA signature), derives
//!    `session_key = HKDF-SHA256(ACCOUNT_PAIR_SESSION_SALT, ecdh_secret, client_random || server_random)`,
//!    signs `client_pub || server_pub` with its own `Cert3` key, and sends encrypted `AccountCredMessage`.
//! 4. **`ServerFinished`** (`type = 4`): responder decrypts and verifies client's `AccountCredMessage`,
//!    derives the same `session_key`, and replies with `AES-256-GCM(session_key, ecdh_secret || server_pub)`.
//!
//! Both peers then install `RecordKey::new(&session_key)` on the kind-17 logical link.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use mc_proto::announce::{AccountCredMessage, EC_POINT_LEN, EC_UNCOMPRESSED, FileKeyMaterial};
use rand::Rng as _;
use sha2::{Digest as _, Sha256};

use crate::cloud_cert::{IdentityCertBundle, pem_to_der};
use crate::device_key::DeviceKey;
use crate::logical_crypto::RecordKey;

/// 32-byte HKDF-SHA256 salt for deriving the `AccountPairHandshake` session key (`RecordKey`).
pub const ACCOUNT_PAIR_SESSION_SALT: [u8; 32] = [
    0x32, 0x9b, 0xfc, 0x53, 0x39, 0x36, 0x55, 0xd7, 0x5a, 0xb0, 0x83, 0x98, 0xca, 0x91, 0x91, 0xef,
    0xfa, 0xa3, 0x37, 0xf2, 0xe0, 0xbe, 0xb5, 0x73, 0xb1, 0xf9, 0xa3, 0xd0, 0x15, 0x57, 0x64, 0x80,
];

/// 32-byte HKDF-SHA256 salt for deriving the persistent paired credential key.
pub const ACCOUNT_PAIR_CRED_SALT: [u8; 32] = [
    0x7a, 0x83, 0xe2, 0xdc, 0x8e, 0x9a, 0x93, 0x37, 0xc7, 0x8e, 0xc1, 0x35, 0xfc, 0x39, 0x9d, 0xc3,
    0x70, 0x56, 0x96, 0xe3, 0x94, 0x9e, 0x49, 0x77, 0xdd, 0xb2, 0xd1, 0x67, 0xfe, 0xb0, 0x08, 0x11,
];

/// OID `2.5.4.3` (`id-at-commonName`) DER tag+len+value prefix.
const OID_COMMON_NAME: &[u8] = &[0x06, 0x03, 0x55, 0x04, 0x03];

/// OID `1.2.840.10045.3.1.7` (`prime256v1`) DER tag+len+value.
const OID_PRIME256V1: &[u8] = &[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];

/// Builds `MiConnectProto.UidFeatureInfo` (`field 1 = 8B random`,
/// `field 2 = SHA-256(random || SHA-256(user_id))`) carried in `LOGI_CONN_SYNC_INFO` (`field 5`)
/// so the peer's `AccountModule::IsSameAccount` recognizes the same Xiaomi account.
#[must_use]
pub fn build_uid_feature(user_id: &str) -> Vec<u8> {
    let mut random = [0_u8; 8];
    rand::rng().fill_bytes(&mut random);
    build_uid_feature_with_random(user_id, &random)
}

/// Deterministic variant of [`build_uid_feature`] for tests and verification.
#[must_use]
pub fn build_uid_feature_with_random(user_id: &str, random: &[u8]) -> Vec<u8> {
    let uid_sha = Sha256::digest(user_id.as_bytes());
    let mut hasher = Sha256::new();
    hasher.update(random);
    hasher.update(uid_sha);
    let digest: [u8; 32] = hasher.finalize().into();
    mc_proto::announce::encode_uid_feature(random, &digest)
}

/// Builds `lyra.continuity.networking.TrustedGroupInfoFrame` (field 15 of
/// `TrustedDeviceInfoFrame`) carrying a signed same-account `CertCredFrame`
/// (`trusted_types = 1`, field 3 = `CredFeature { type = 3, cert_cred = { random, cert3_der, sig } }`).
pub fn build_same_account_trusted_group_info(
    bundle: &IdentityCertBundle,
) -> Result<Vec<u8>, AccountPairError> {
    let cert3_key = bundle
        .device_key()
        .map_err(|error| AccountPairError::Key(error.to_string()))?;
    let cert3_der = bundle
        .cert3_der()
        .map_err(|error| AccountPairError::Malformed(error.to_string()))?;
    let mut random = [0_u8; 32];
    rand::rng().fill_bytes(&mut random);
    let signature = cert3_key
        .sign_ecdsa_sha256_der(&random)
        .map_err(|error| AccountPairError::Key(error.to_string()))?;

    let mut cert_cred = mc_proto::pb::Encoder::new();
    cert_cred
        .bytes(1, &random)
        .bytes(2, &cert3_der)
        .bytes(3, &signature);

    let mut cred_feature = mc_proto::pb::Encoder::new();
    cred_feature.varint(1, 3).bytes(4, cert_cred.as_slice());

    let mut group_info = mc_proto::pb::Encoder::new();
    group_info.varint(1, 1).bytes(3, cred_feature.as_slice());
    Ok(group_info.into_vec())
}

/// Errors encountered during `AccountPairHandshake`.
#[derive(Debug, thiserror::Error)]
pub enum AccountPairError {
    /// Local device key or ephemeral key error.
    #[error("key error: {0}")]
    Key(String),
    /// AES-256-GCM encryption or decryption error.
    #[error("handshake AEAD error: {0}")]
    Aead(String),
    /// Malformed protobuf or X.509 certificate payload.
    #[error("malformed peer credential: {0}")]
    Malformed(String),
    /// Peer's certificate does not belong to the same Xiaomi account.
    #[error("peer certificate account mismatch: {0}")]
    AccountMismatch(String),
    /// Peer's ECDSA signature or session-key proof failed verification.
    #[error("peer authentication verification failed: {0}")]
    VerificationFailed(String),
}

/// Information extracted from a peer's X.509 `Cert3`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedPeerCert {
    /// Subject Common Name (`lyra.<uid_did_hash>.<did_long>.<device_type>`).
    pub common_name: String,
    /// Uncompressed 65-byte P-256 public key point from `SubjectPublicKeyInfo`.
    pub public_point: [u8; EC_POINT_LEN],
}

/// Initiator state machine for the four-step `AccountPairHandshake`.
pub struct AccountPairInitiator {
    user_id: String,
    cert3_pem: Vec<u8>,
    cert3_key: DeviceKey,
    local_eph: DeviceKey,
    client_random: [u8; 32],
    ecdh_secret: Option<[u8; 32]>,
    server_eph_pub: Option<[u8; EC_POINT_LEN]>,
    session_key: Option<[u8; 32]>,
    peer_did: Option<String>,
}

impl AccountPairInitiator {
    /// Creates a new initiator and returns the ephemeral key material for `ClientNotify`.
    pub fn start(bundle: &IdentityCertBundle) -> Result<(Self, FileKeyMaterial), AccountPairError> {
        let cert3_key = bundle
            .device_key()
            .map_err(|error| AccountPairError::Key(error.to_string()))?;
        let local_eph = DeviceKey::generate();
        let mut client_random = [0_u8; 32];
        rand::rng().fill_bytes(&mut client_random);
        let km = FileKeyMaterial {
            random: client_random,
            point: local_eph.public_point(),
        };
        Ok((
            Self {
                user_id: bundle.user_id.clone(),
                cert3_pem: bundle.cert3_pem.as_bytes().to_vec(),
                cert3_key,
                local_eph,
                client_random,
                ecdh_secret: None,
                server_eph_pub: None,
                session_key: None,
                peer_did: None,
            },
            km,
        ))
    }

    /// Processes `ServerNotify`, verifies the responder's same-account certificate and
    /// signature, and returns the encrypted `AccountCredMessage` for `ClientFinished`.
    pub fn handle_server_notify(
        &mut self,
        server_key: &FileKeyMaterial,
        encrypted_server_cred: &[u8],
    ) -> Result<Vec<u8>, AccountPairError> {
        let ecdh_secret = self
            .local_eph
            .shared_secret(&server_key.point)
            .map_err(|error| AccountPairError::Key(error.to_string()))?;
        let ecdh_cipher = RecordKey::new(&ecdh_secret);
        let cred_bytes = ecdh_cipher
            .open(encrypted_server_cred)
            .map_err(|error| AccountPairError::Aead(error.to_string()))?;
        let peer_cred = AccountCredMessage::decode(&cred_bytes)
            .map_err(|error| AccountPairError::Malformed(error.to_string()))?;

        let local_pub = self.local_eph.public_point();
        let peer_did = verify_peer_cred(&peer_cred, &self.user_id, &server_key.point, &local_pub)?;

        let session_key = derive_account_pair_key(
            &ACCOUNT_PAIR_SESSION_SALT,
            &ecdh_secret,
            &self.client_random,
            &server_key.random,
        );

        let client_cred = build_local_cred(
            &self.cert3_key,
            &self.cert3_pem,
            &local_pub,
            &server_key.point,
        )?;
        let encrypted_client_cred = ecdh_cipher
            .seal(&client_cred.encode())
            .map_err(|error| AccountPairError::Aead(error.to_string()))?;

        self.ecdh_secret = Some(ecdh_secret);
        self.server_eph_pub = Some(server_key.point);
        self.session_key = Some(session_key);
        self.peer_did = Some(peer_did);

        Ok(encrypted_client_cred)
    }

    /// Verifies `ServerFinished.session_proof` and returns the negotiated [`RecordKey`]
    /// and verified peer `did_long`.
    pub fn finish(self, session_proof: &[u8]) -> Result<(RecordKey, String), AccountPairError> {
        let ecdh_secret = self
            .ecdh_secret
            .ok_or_else(|| AccountPairError::Malformed("missing ecdh state".to_owned()))?;
        let server_pub = self
            .server_eph_pub
            .ok_or_else(|| AccountPairError::Malformed("missing server key state".to_owned()))?;
        let session_key = self
            .session_key
            .ok_or_else(|| AccountPairError::Malformed("missing session key".to_owned()))?;
        let peer_did = self.peer_did.unwrap_or_default();

        let record_key = RecordKey::new(&session_key);
        let plain = record_key
            .open(session_proof)
            .map_err(|error| AccountPairError::VerificationFailed(error.to_string()))?;

        let mut expected = Vec::with_capacity(ecdh_secret.len() + server_pub.len());
        expected.extend_from_slice(&ecdh_secret);
        expected.extend_from_slice(&server_pub);
        if plain != expected {
            return Err(AccountPairError::VerificationFailed(
                "session key confirmation payload mismatch".to_owned(),
            ));
        }

        Ok((record_key, peer_did))
    }
}

/// Responder state machine for the four-step `AccountPairHandshake`.
pub struct AccountPairResponder {
    user_id: String,
    client_random: [u8; 32],
    server_random: [u8; 32],
    client_eph_pub: [u8; EC_POINT_LEN],
    server_eph_pub: [u8; EC_POINT_LEN],
    ecdh_secret: [u8; 32],
}

impl AccountPairResponder {
    /// Processes `ClientNotify`, builds the responder's ephemeral key material and
    /// encrypted `AccountCredMessage` for `ServerNotify`.
    pub fn respond_client_notify(
        bundle: &IdentityCertBundle,
        client_key: &FileKeyMaterial,
    ) -> Result<(Self, FileKeyMaterial, Vec<u8>), AccountPairError> {
        let cert3_key = bundle
            .device_key()
            .map_err(|error| AccountPairError::Key(error.to_string()))?;
        let server_eph = DeviceKey::generate();
        let server_eph_pub = server_eph.public_point();
        let mut server_random = [0_u8; 32];
        rand::rng().fill_bytes(&mut server_random);

        let ecdh_secret = server_eph
            .shared_secret(&client_key.point)
            .map_err(|error| AccountPairError::Key(error.to_string()))?;

        let server_cred = build_local_cred(
            &cert3_key,
            bundle.cert3_pem.as_bytes(),
            &server_eph_pub,
            &client_key.point,
        )?;
        let ecdh_cipher = RecordKey::new(&ecdh_secret);
        let encrypted_server_cred = ecdh_cipher
            .seal(&server_cred.encode())
            .map_err(|error| AccountPairError::Aead(error.to_string()))?;

        let server_km = FileKeyMaterial {
            random: server_random,
            point: server_eph_pub,
        };
        let state = Self {
            user_id: bundle.user_id.clone(),
            client_random: client_key.random,
            server_random,
            client_eph_pub: client_key.point,
            server_eph_pub,
            ecdh_secret,
        };
        Ok((state, server_km, encrypted_server_cred))
    }

    /// Processes `ClientFinished`, verifies the initiator's same-account certificate and
    /// signature, and returns `(session_proof, RecordKey, peer_did_long)`.
    pub fn finish_client_finished(
        self,
        encrypted_client_cred: &[u8],
    ) -> Result<(Vec<u8>, RecordKey, String), AccountPairError> {
        let ecdh_cipher = RecordKey::new(&self.ecdh_secret);
        let cred_bytes = ecdh_cipher
            .open(encrypted_client_cred)
            .map_err(|error| AccountPairError::Aead(error.to_string()))?;
        let peer_cred = AccountCredMessage::decode(&cred_bytes)
            .map_err(|error| AccountPairError::Malformed(error.to_string()))?;

        let peer_did = verify_peer_cred(
            &peer_cred,
            &self.user_id,
            &self.client_eph_pub,
            &self.server_eph_pub,
        )?;

        let session_key = derive_account_pair_key(
            &ACCOUNT_PAIR_SESSION_SALT,
            &self.ecdh_secret,
            &self.client_random,
            &self.server_random,
        );
        let record_key = RecordKey::new(&session_key);

        let mut proof_plain =
            Vec::with_capacity(self.ecdh_secret.len() + self.server_eph_pub.len());
        proof_plain.extend_from_slice(&self.ecdh_secret);
        proof_plain.extend_from_slice(&self.server_eph_pub);
        let session_proof = record_key
            .seal(&proof_plain)
            .map_err(|error| AccountPairError::Aead(error.to_string()))?;

        Ok((session_proof, record_key, peer_did))
    }
}

/// Derives a 32-byte `AccountPairHandshake` key via `HKDF-SHA256(salt, ecdh_secret, client_random || server_random)`.
#[must_use]
pub fn derive_account_pair_key(
    salt: &[u8; 32],
    ecdh_secret: &[u8; 32],
    client_random: &[u8; 32],
    server_random: &[u8; 32],
) -> [u8; 32] {
    let mut info = [0_u8; 64];
    info[..32].copy_from_slice(client_random);
    info[32..].copy_from_slice(server_random);
    let mut out = [0_u8; 32];
    let prk = ring::hkdf::Salt::new(ring::hkdf::HKDF_SHA256, salt).extract(ecdh_secret);
    let info_slices = [info.as_slice()];
    prk.expand(&info_slices, ring::hkdf::HKDF_SHA256)
        .expect("32-byte HKDF output")
        .fill(&mut out)
        .expect("32-byte HKDF fill");
    out
}

/// Verifies that a Lyra `Cert3` CN (`lyra.<uid_did_hash>.<did_long>.<device_type>[.<flag>]`)
/// belongs to `local_user_id` and returns the peer's `did_long`.
pub fn verify_same_account_cn(cn: &str, local_user_id: &str) -> Result<String, AccountPairError> {
    let parts: Vec<&str> = cn.split('.').collect();
    if parts.len() < 4 || parts[0] != "lyra" {
        return Err(AccountPairError::Malformed(format!(
            "unexpected cert CN `{cn}`"
        )));
    }
    let peer_hash = parts[1];
    let peer_did = parts[2];
    let mut input = String::with_capacity(peer_did.len() + local_user_id.len());
    input.push_str(peer_did);
    input.push_str(local_user_id);
    let expected = URL_SAFE_NO_PAD.encode(Sha256::digest(input.as_bytes()));
    if expected != peer_hash {
        return Err(AccountPairError::AccountMismatch(format!(
            "peer cert CN hash does not match local account (did={peer_did})"
        )));
    }
    Ok(peer_did.to_owned())
}

/// Extracts the leaf Subject Common Name (`CN=lyra...`) and 65-byte uncompressed P-256
/// public key point from a PEM- or DER-encoded X.509 certificate.
pub fn extract_cert_cn_and_p256_pubkey(
    cert_bytes: &[u8],
) -> Result<ParsedPeerCert, AccountPairError> {
    let der = if let Ok(text) = std::str::from_utf8(cert_bytes)
        && text.contains("-----BEGIN CERTIFICATE-----")
    {
        pem_to_der(text, "CERTIFICATE")
            .map_err(|error| AccountPairError::Malformed(error.to_string()))?
    } else {
        cert_bytes.to_vec()
    };

    let common_name = find_lyra_cn_in_der(&der).ok_or_else(|| {
        AccountPairError::Malformed("certificate missing lyra CN attribute".to_owned())
    })?;
    let public_point = find_p256_pubkey_in_der(&der).ok_or_else(|| {
        AccountPairError::Malformed("certificate missing P-256 SubjectPublicKeyInfo".to_owned())
    })?;

    Ok(ParsedPeerCert {
        common_name,
        public_point,
    })
}

fn build_local_cred(
    cert3_key: &DeviceKey,
    cert3_pem: &[u8],
    local_eph_pub: &[u8; EC_POINT_LEN],
    peer_eph_pub: &[u8; EC_POINT_LEN],
) -> Result<AccountCredMessage, AccountPairError> {
    let mut msg = Vec::with_capacity(EC_POINT_LEN * 2);
    msg.extend_from_slice(local_eph_pub);
    msg.extend_from_slice(peer_eph_pub);
    let signature = cert3_key
        .sign_ecdsa_sha256_der(&msg)
        .map_err(|error| AccountPairError::Key(error.to_string()))?;
    Ok(AccountCredMessage {
        cert3_pem: cert3_pem.to_vec(),
        signature,
    })
}

fn verify_peer_cred(
    peer_cred: &AccountCredMessage,
    local_user_id: &str,
    signer_eph_pub: &[u8; EC_POINT_LEN],
    verifier_eph_pub: &[u8; EC_POINT_LEN],
) -> Result<String, AccountPairError> {
    let parsed = extract_cert_cn_and_p256_pubkey(&peer_cred.cert3_pem)?;
    let peer_did = verify_same_account_cn(&parsed.common_name, local_user_id)?;

    let mut signed_msg = Vec::with_capacity(EC_POINT_LEN * 2);
    signed_msg.extend_from_slice(signer_eph_pub);
    signed_msg.extend_from_slice(verifier_eph_pub);
    DeviceKey::verify_ecdsa_sha256_der(&parsed.public_point, &signed_msg, &peer_cred.signature)
        .map_err(|error| {
            AccountPairError::VerificationFailed(format!("ECDSA signature invalid: {error}"))
        })?;
    Ok(peer_did)
}

fn find_lyra_cn_in_der(der: &[u8]) -> Option<String> {
    let mut offset = 0;
    while let Some(pos) = find_subslice(&der[offset..], OID_COMMON_NAME) {
        let val_start = offset + pos + OID_COMMON_NAME.len();
        if let Some((tag, content, _)) = parse_der_tlv(&der[val_start..])
            && matches!(tag, 0x0c | 0x13 | 0x16)
            && let Ok(text) = std::str::from_utf8(content)
            && text.starts_with("lyra.")
        {
            return Some(text.to_owned());
        }
        offset = val_start;
    }
    None
}

fn find_p256_pubkey_in_der(der: &[u8]) -> Option<[u8; EC_POINT_LEN]> {
    let mut offset = 0;
    while let Some(pos) = find_subslice(&der[offset..], OID_PRIME256V1) {
        let after = offset + pos + OID_PRIME256V1.len();
        if let Some((0x03, bits, _)) = parse_der_tlv(&der[after..])
            && bits.len() == 1 + EC_POINT_LEN
            && bits[0] == 0x00
            && bits[1] == EC_UNCOMPRESSED
        {
            let mut point = [0_u8; EC_POINT_LEN];
            point.copy_from_slice(&bits[1..]);
            return Some(point);
        }
        offset = after;
    }
    None
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn parse_der_tlv(bytes: &[u8]) -> Option<(u8, &[u8], usize)> {
    let tag = *bytes.first()?;
    let len_byte = *bytes.get(1)?;
    let (len, header_len) = if len_byte < 0x80 {
        (usize::from(len_byte), 2)
    } else {
        let num_bytes = usize::from(len_byte & 0x7f);
        if num_bytes == 0 || num_bytes > 4 || bytes.len() < 2 + num_bytes {
            return None;
        }
        let mut len = 0usize;
        for &b in &bytes[2..2 + num_bytes] {
            len = (len << 8) | usize::from(b);
        }
        (len, 2 + num_bytes)
    };
    let end = header_len.checked_add(len)?;
    if end > bytes.len() {
        return None;
    }
    Some((tag, &bytes[header_len..end], end))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::uid_hash_hex;
    use crate::cloud_cert::{build_ecdsa_p256_csr_der, cert3_subject_cn, der_to_pem};
    use mc_proto::did::DidLong;

    fn fake_bundle(user_id: &str, did_text: &str) -> IdentityCertBundle {
        let key = DeviceKey::generate();
        let did = DidLong::parse(did_text).expect("valid did");
        let cn = cert3_subject_cn(&did, user_id, 14);
        // CSR DER embeds both the exact `CN=lyra...` UTF8String and the P-256 SubjectPublicKeyInfo.
        let fake_cert_der = build_ecdsa_p256_csr_der(&key, &cn).expect("der");
        let cert_pem = der_to_pem(&fake_cert_der, "CERTIFICATE");
        let mut hex_key = String::with_capacity(64);
        for b in key.scalar() {
            use std::fmt::Write as _;
            let _ = write!(&mut hex_key, "{b:02x}");
        }
        IdentityCertBundle {
            user_id: user_id.to_owned(),
            uid_hash_hex: uid_hash_hex(user_id),
            did_long: did.to_text(),
            did_short: did.short().to_text(),
            uni_did: "test-unidid".to_owned(),
            device_type: 14,
            private_key_hex: hex_key,
            cert2_pem: cert_pem.clone(),
            cert3_pem: cert_pem,
            enrolled_at_unix: 1_700_000_000,
        }
    }

    #[test]
    fn full_four_step_account_pair_handshake_succeeds_for_same_account() {
        let phone = fake_bundle("1000000001", "Gis8TVpr");
        let mac = fake_bundle("1000000001", "Dx4tPFpr");

        // Step 1: ClientNotify
        let (mut initiator, client_km) = AccountPairInitiator::start(&mac).expect("start");
        // Step 2: ServerNotify
        let (responder, server_km, enc_server_cred) =
            AccountPairResponder::respond_client_notify(&phone, &client_km).expect("server notify");
        // Step 3: ClientFinished
        let enc_client_cred = initiator
            .handle_server_notify(&server_km, &enc_server_cred)
            .expect("client finished");
        // Step 4: ServerFinished
        let (session_proof, server_record_key, client_did) = responder
            .finish_client_finished(&enc_client_cred)
            .expect("server finished");
        let (client_record_key, server_did) = initiator.finish(&session_proof).expect("verify");

        assert_eq!(client_did, "Dx4tPFpr");
        assert_eq!(server_did, "Gis8TVpr");

        // Both sides derived identical AES-256-GCM RecordKeys
        let ct = client_record_key.seal(b"hello same account").expect("seal");
        let pt = server_record_key.open(&ct).expect("open");
        assert_eq!(pt, b"hello same account");
    }

    #[test]
    fn rejects_peer_from_different_account() {
        let phone = fake_bundle("1000000001", "Gis8TVpr");
        let other_mac = fake_bundle("9999999999", "Dx4tPFpr");

        let (mut initiator, client_km) = AccountPairInitiator::start(&other_mac).expect("start");
        let (_, server_km, enc_server_cred) =
            AccountPairResponder::respond_client_notify(&phone, &client_km).expect("server notify");
        let err = initiator
            .handle_server_notify(&server_km, &enc_server_cred)
            .expect_err("must reject different account");
        assert!(matches!(err, AccountPairError::AccountMismatch(_)));
    }

    #[test]
    fn uid_feature_encodes_random_and_sha256_of_random_plus_uid_sha() {
        let random = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
        let encoded = build_uid_feature_with_random("1000000001", &random);
        let fields = mc_proto::pb::decode(&encoded).expect("valid protobuf");
        assert_eq!(mc_proto::pb::bytes(&fields, 1), Some(random.as_slice()));

        let uid_sha = Sha256::digest(b"1000000001");
        let mut expected = Sha256::new();
        expected.update(random);
        expected.update(uid_sha);
        assert_eq!(
            mc_proto::pb::bytes(&fields, 2),
            Some(expected.finalize().as_slice())
        );
    }
}
