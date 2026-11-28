//! Xiaomi account material, read from the macOS keychain.
//!
//! lyra's networking refuses to start until an account sync has happened — asking
//! the vendor SDK for a pairing QR without one fails with
//! "Add device QR is unavailable before Lyra account sync completes" — so a
//! standalone client has to supply the same account material the vendor app uses.
//!
//! That material is already on the machine: the vendor app stores it in the login
//! keychain under `com.xiaomi.hyperConnect*` services, and the entries are
//! readable by a separately built binary. The four services needed are:
//!
//! | service | contents |
//! | ------- | -------- |
//! | `..._MPUserIdKey` | the numeric account id, as text |
//! | `..._MPPassTokenKey` | the account's pass token |
//! | `..._MPDeviceIdKey` | the account device id used for signatures |
//! | `com.xiaomi.hyperConnect.storage` | auxiliary encrypted storage |
//!
//! Nothing here talks to the network or derives a session; it only imports what
//! the app already has. [`AccountMaterial`] deliberately implements `Debug` by
//! hand so a token cannot reach a log by accident.

#[cfg(target_os = "macos")]
mod platform {
    use security_framework::item::{ItemClass, ItemSearchOptions, SearchResult};

    use super::AccountError;

    /// Reads the password bytes of the generic-password item with this service.
    pub fn read_service(service: &str) -> Result<Option<Vec<u8>>, AccountError> {
        let mut options = ItemSearchOptions::new();
        options
            .class(ItemClass::generic_password())
            .service(service)
            .load_data(true)
            .limit(1);
        let results = match options.search() {
            Ok(results) => results,
            Err(error) if error.code() == -25300 => return Ok(None),
            Err(error) => return Err(AccountError::Keychain(error.to_string())),
        };
        for result in results {
            if let SearchResult::Data(bytes) = result {
                return Ok(Some(bytes));
            }
        }
        Ok(None)
    }
}

/// A keychain or local account storage entry that could not be read or saved.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AccountError {
    /// The platform does not expose this material.
    #[error("account import is not supported on this platform")]
    Unsupported,
    /// The keychain refused the lookup.
    #[error("keychain error: {0}")]
    Keychain(String),
    /// A required entry is missing, which usually means neither `mcl login` nor
    /// the official app has signed in on this machine.
    #[error("missing account entry `{0}`; run `mcl login` or sign in to the official app")]
    Missing(&'static str),
    /// An entry was present but not valid UTF-8.
    #[error("keychain entry `{0}` is not text")]
    NotText(&'static str),
    /// Local standalone account file (`~/.config/mcl/account.json`) I/O or JSON error.
    #[error("local account storage error: {0}")]
    Storage(String),
}

/// The keychain service holding the numeric account id.
pub const SERVICE_USER_ID: &str = "com.xiaomi.hyperConnect_MPUserIdKey";

/// The keychain service holding the account pass token.
pub const SERVICE_PASS_TOKEN: &str = "com.xiaomi.hyperConnect_MPPassTokenKey";

/// The keychain service holding the account device id.
pub const SERVICE_DEVICE_ID: &str = "com.xiaomi.hyperConnect_MPDeviceIdKey";

/// The keychain service holding the encrypted `cUserId`.
pub const SERVICE_C_USER_ID: &str = "com.xiaomi.hyperConnect_MPcUserIdKey";

/// The keychain service holding the auxiliary storage blob.
pub const SERVICE_STORAGE: &str = "com.xiaomi.hyperConnect.storage";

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
    /// Imports the account material from the login keychain.
    pub fn import() -> Result<Self, AccountError> {
        let user_id = required(SERVICE_USER_ID)?;
        let c_user_id = read_service(SERVICE_C_USER_ID)?
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty());
        let pass_token = required(SERVICE_PASS_TOKEN)?;
        let device_id = required(SERVICE_DEVICE_ID)?;
        let storage = read_service(SERVICE_STORAGE)?;
        Ok(Self {
            user_id: user_id.trim().to_owned(),
            c_user_id,
            pass_token: pass_token.trim().to_owned(),
            device_id: device_id.trim().to_owned(),
            storage,
        })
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

    /// Loads standalone credentials from `~/.config/mcl/account.json` when present,
    /// otherwise falls back to importing from the macOS login keychain.
    pub fn import_standalone_or_keychain() -> Result<(Self, AccountSource), AccountError> {
        let path = StoredAccount::default_path();
        if path.exists() {
            let stored = StoredAccount::load(&path)?;
            return Ok((stored.into_material(), AccountSource::Standalone(path)));
        }
        let material = Self::import()?;
        Ok((material, AccountSource::Keychain))
    }
}

/// Where local Xiaomi account credentials were loaded from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountSource {
    /// Independent `mcl login` credentials stored at `~/.config/mcl/account.json`.
    Standalone(std::path::PathBuf),
    /// Imported from the macOS login keychain written by the official Xiaomi app.
    Keychain,
}

/// Standalone Xiaomi account credentials obtained via `mcl login` and stored
/// locally at `~/.config/mcl/account.json` with `0600` permissions.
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
    /// Default storage path: `~/.config/mcl/account.json`.
    #[must_use]
    pub fn default_path() -> std::path::PathBuf {
        let home = std::env::var_os("HOME")
            .map_or_else(|| std::path::PathBuf::from("."), std::path::PathBuf::from);
        home.join(".config").join("mcl").join("account.json")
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

#[cfg(target_os = "macos")]
pub(crate) fn read_service(service: &str) -> Result<Option<Vec<u8>>, AccountError> {
    platform::read_service(service)
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn read_service(_service: &str) -> Result<Option<Vec<u8>>, AccountError> {
    Err(AccountError::Unsupported)
}

fn required(service: &'static str) -> Result<String, AccountError> {
    let bytes = read_service(service)?.ok_or(AccountError::Missing(service))?;
    String::from_utf8(bytes).map_err(|_| AccountError::NotText(service))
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

    /// Imports the real keychain entries. Ignored by default because the keychain
    /// may be locked, and reading it can raise a system prompt.
    #[test]
    #[ignore = "reads the login keychain"]
    fn imports_the_local_account() {
        let material = AccountMaterial::import().expect("account material");
        assert!(material.is_complete());
        assert!(material.user_id.chars().all(|c| c.is_ascii_digit()));
    }
}
