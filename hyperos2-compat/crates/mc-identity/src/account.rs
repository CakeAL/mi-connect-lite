//! Standalone Xiaomi account credentials persisted in the per-user `mcl`
//! configuration directory (`%APPDATA%\mcl-windows` on Windows, `~/.config/mcl`
//! elsewhere).
//!
//! Credentials are obtained directly via Xiaomi Passport QR login (`mcl login`
//! or in-app QR sign-in) without reading any other application's Keychain
//! items. [`AccountMaterial`] and [`StoredAccount`] deliberately implement
//! `Debug` by hand so tokens never appear in logs.

/// Errors returned while reading or saving standalone account credentials.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AccountError {
    /// Standalone credentials have not been saved yet (`mcl login`).
    #[error("missing account entry `{0}`; run `mcl login` first")]
    Missing(&'static str),
    /// An account field could not be decoded as UTF-8 text.
    #[error("account entry `{0}` is not text")]
    NotText(&'static str),
    /// Local standalone account file (`mcl/account.json` in the per-user
    /// configuration directory) I/O or JSON error.
    #[error("local account storage error: {0}")]
    Storage(String),
}

/// What the account layer needs from the machine.
#[derive(Clone, PartialEq, Eq)]
pub struct AccountMaterial {
    /// Numeric account id.
    pub user_id: String,
    /// Encrypted user id (`cUserId`) used in cloud API cookies.
    pub c_user_id: Option<String>,
    /// Pass token, used to mint service tokens.
    pub pass_token: String,
    /// Account device id, used in signatures.
    pub device_id: String,
    /// Auxiliary storage blob, kept verbatim.
    pub storage: Option<Vec<u8>>,
}

impl std::fmt::Debug for AccountMaterial {
    /// Prints lengths instead of values so tokens cannot reach a log.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccountMaterial")
            .field("user_id", &redact(&self.user_id))
            .field(
                "c_user_id",
                &self
                    .c_user_id
                    .as_deref()
                    .map_or_else(|| "<absent>".to_owned(), redact),
            )
            .field(
                "pass_token",
                &format_args!("<{} bytes>", self.pass_token.len()),
            )
            .field("device_id", &redact(&self.device_id))
            .field(
                "storage",
                &format_args!("<{} bytes>", self.storage.as_ref().map_or(0, Vec::len)),
            )
            .finish()
    }
}

impl AccountMaterial {
    /// Loads standalone credentials from [`StoredAccount::default_path`].
    pub fn load_standalone() -> Result<(Self, std::path::PathBuf), AccountError> {
        let path = StoredAccount::default_path();
        if !path.exists() {
            return Err(AccountError::Missing("account.json"));
        }
        let stored = StoredAccount::load(&path)?;
        Ok((stored.into_material(), path))
    }

    /// Whether every field is non-empty.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        !self.user_id.is_empty() && !self.pass_token.is_empty() && !self.device_id.is_empty()
    }

    /// Two-byte account hash published in mDNS adverts and `Hello` messages.
    #[must_use]
    pub fn uid_hash(&self) -> [u8; 2] {
        uid_hash(&self.user_id)
    }

    /// Uppercase four-character hex form of [`Self::uid_hash`].
    #[must_use]
    pub fn uid_hash_hex(&self) -> String {
        uid_hash_hex(&self.user_id)
    }
}

/// Standalone Xiaomi account credentials obtained via `mcl login` and stored
/// locally at `mcl/account.json` in the per-user configuration directory with
/// `0600` permissions on Unix.
#[derive(Clone, PartialEq, Eq)]
pub struct StoredAccount {
    /// Numeric Xiaomi account id.
    pub user_id: String,
    /// Encrypted user id (`cUserId`), when returned by Passport.
    pub c_user_id: Option<String>,
    /// Passport `passToken` used to mint `miconnect` service tokens.
    pub pass_token: String,
    /// Account device id used in Passport cookies and signatures.
    pub device_id: String,
    /// Unix timestamp (seconds) when the standalone login completed.
    pub logged_in_at_unix: u64,
}

impl std::fmt::Debug for StoredAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredAccount")
            .field("user_id", &redact(&self.user_id))
            .field(
                "c_user_id",
                &self
                    .c_user_id
                    .as_deref()
                    .map_or_else(|| "<absent>".to_owned(), redact),
            )
            .field(
                "pass_token",
                &format_args!("<{} bytes>", self.pass_token.len()),
            )
            .field("device_id", &redact(&self.device_id))
            .field("logged_in_at_unix", &self.logged_in_at_unix)
            .finish()
    }
}

impl StoredAccount {
    /// Default storage path: `account.json` under the per-user `mcl`
    /// configuration directory (`%APPDATA%\mcl-windows` on Windows, `~/.config/mcl`
    /// elsewhere). It never depends on the process working directory.
    #[must_use]
    pub fn default_path() -> std::path::PathBuf {
        mc_core::paths::config_dir().join("account.json")
    }

    /// Loads standalone credentials from a JSON file on disk.
    pub fn load(path: &std::path::Path) -> Result<Self, AccountError> {
        let text = std::fs::read_to_string(path)
            .map_err(|error| AccountError::Storage(format!("read {}: {error}", path.display())))?;
        let value: serde_json::Value = serde_json::from_str(&text)
            .map_err(|error| AccountError::Storage(format!("parse {}: {error}", path.display())))?;
        let req = |key: &str| -> Result<String, AccountError> {
            value
                .get(key)
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| {
                    AccountError::Storage(format!("missing `{key}` in {}", path.display()))
                })
        };
        let c_user_id = value
            .get("c_user_id")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        Ok(Self {
            user_id: req("user_id")?,
            c_user_id,
            pass_token: req("pass_token")?,
            device_id: req("device_id")?,
            logged_in_at_unix: value
                .get("logged_in_at_unix")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0),
        })
    }

    /// Saves standalone credentials to disk with owner-only (`0600`) permissions.
    pub fn save(&self, path: &std::path::Path) -> Result<(), AccountError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                AccountError::Storage(format!("create {}: {error}", parent.display()))
            })?;
        }
        let body = serde_json::json!({
            "user_id": self.user_id,
            "c_user_id": self.c_user_id,
            "pass_token": self.pass_token,
            "device_id": self.device_id,
            "logged_in_at_unix": self.logged_in_at_unix,
        });
        let rendered = serde_json::to_string_pretty(&body)
            .map_err(|error| AccountError::Storage(error.to_string()))?;
        std::fs::write(path, rendered)
            .map_err(|error| AccountError::Storage(format!("write {}: {error}", path.display())))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(
                |error| AccountError::Storage(format!("chmod {}: {error}", path.display())),
            )?;
        }
        Ok(())
    }

    /// Converts into an [`AccountMaterial`] usable with Passport and cloud enrollment.
    #[must_use]
    pub fn into_material(self) -> AccountMaterial {
        AccountMaterial {
            user_id: self.user_id,
            c_user_id: self.c_user_id,
            pass_token: self.pass_token,
            device_id: self.device_id,
            storage: None,
        }
    }
}

/// Computes the two-byte Lyra `uid_hash`: the first two bytes of `SHA-256(user_id)`.
#[must_use]
pub fn uid_hash(user_id: &str) -> [u8; 2] {
    use sha2::{Digest as _, Sha256};
    let digest = Sha256::digest(user_id.as_bytes());
    [digest[0], digest[1]]
}

/// Formats [`uid_hash`] as four uppercase hex characters (e.g. `"A1B2"`).
#[must_use]
pub fn uid_hash_hex(user_id: &str) -> String {
    let [hi, lo] = uid_hash(user_id);
    format!("{hi:02X}{lo:02X}")
}

/// Shows only the leading and trailing characters of an identifier.
fn redact(value: &str) -> String {
    let characters: Vec<char> = value.chars().collect();
    match characters.len() {
        0 => "<empty>".to_owned(),
        1..=4 => "<short>".to_owned(),
        length => {
            let head: String = characters.iter().take(2).collect();
            let tail: String = characters.iter().skip(length - 2).collect();
            format!("{head}..{tail}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_output_hides_secrets() {
        let material = AccountMaterial {
            user_id: "2400000000".to_owned(),
            c_user_id: Some("secret-c-user-id".to_owned()),
            pass_token: "super-secret-token".to_owned(),
            device_id: "12345678901234567890".to_owned(),
            storage: Some(vec![0; 10]),
        };
        let rendered = format!("{material:?}");
        assert!(
            !rendered.contains("super-secret-token"),
            "the pass token must never appear in Debug output: {rendered}"
        );
        assert!(
            !rendered.contains("secret-c-user-id"),
            "c_user_id must be redacted in Debug output: {rendered}"
        );
        assert!(rendered.contains("<18 bytes>"), "token length is reported");
        assert!(
            rendered.contains("<10 bytes>"),
            "storage length is reported"
        );
    }

    #[test]
    fn redaction_keeps_only_the_edges() {
        assert_eq!(redact(""), "<empty>");
        assert_eq!(redact("abc"), "<short>");
        assert_eq!(redact("1000000001"), "10..01");
    }

    #[test]
    fn stored_account_round_trips_and_sets_0600_mode() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("mcl-account-test-{unique}.json"));
        let account = StoredAccount {
            user_id: "1000000001".to_owned(),
            c_user_id: Some("example-c-user-id".to_owned()),
            pass_token: "example-pass-token".to_owned(),
            device_id: "wb_0123456789abcdef".to_owned(),
            logged_in_at_unix: 1_700_000_000,
        };
        account.save(&path).expect("save account");
        let loaded = StoredAccount::load(&path).expect("load account");
        assert_eq!(loaded, account);
        let debug_str = format!("{loaded:?}");
        assert!(!debug_str.contains("example-pass-token"));
        assert!(!debug_str.contains("example-c-user-id"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn completeness_requires_every_field() {
        let complete = AccountMaterial {
            user_id: "1".to_owned(),
            c_user_id: None,
            pass_token: "t".to_owned(),
            device_id: "d".to_owned(),
            storage: None,
        };
        assert!(complete.is_complete());
        let missing = AccountMaterial {
            pass_token: String::new(),
            ..complete
        };
        assert!(!missing.is_complete());
    }

    #[test]
    fn uid_hash_takes_first_two_sha256_bytes() {
        use sha2::{Digest as _, Sha256};
        let digest = Sha256::digest(b"2400000000");
        assert_eq!(uid_hash("2400000000"), [digest[0], digest[1]]);
        assert_eq!(
            uid_hash_hex("2400000000"),
            format!("{:02X}{:02X}", digest[0], digest[1])
        );
    }
}
