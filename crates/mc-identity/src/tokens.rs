//! Service tokens the vendor app already cached.
//!
//! Minting a service token costs a network round trip and a live credential, but
//! it turns out not to be necessary: the vendor app keeps a cache of them in the
//! login keychain, under `com.xiaomi.hyperConnect_MPPassportEntityKey`. The value
//! is hex-encoded binary plist holding an `NSKeyedArchiver` archive whose root is
//! a dictionary of **sid → credentials**.
//!
//! Decoded from a live machine, the cache holds five services:
//!
//! | sid | service token | ssecurity |
//! | --- | ------------- | --------- |
//! | `passportapi` | 364 chars | 24 chars |
//! | `miconnect` | 300 chars | 24 chars |
//! | `micloud` | 429 chars | 24 chars |
//! | `micloudfind` | 364 chars | 24 chars |
//! | `deviceinfo` | 364 chars | 24 chars |
//!
//! `miconnect` is the one the lyra identity layer uses, which is why it matters
//! here: it can be read without network I/O, without the account password and
//! without the vendor app running.
//!
//! The debug representation prints lengths rather than tokens, for the same reason
//! [`super::AccountMaterial`] does.

use std::collections::BTreeMap;

/// Keychain service holding the cache.
pub const SERVICE: &str = "com.xiaomi.hyperConnect_MPPassportEntityKey";

/// The sid the lyra identity layer uses.
pub const SID_LYRA: &str = "miconnect";

/// Credentials cached for one service id.
#[derive(Clone, PartialEq, Eq)]
pub struct CachedCredentials {
    /// Service token for this sid.
    pub service_token: String,
    /// Secret the request signatures use.
    pub ssecurity: String,
    /// Two short fields the vendor app stores alongside; meanings unknown.
    pub ph: Option<String>,
    /// The second short field stored alongside; meaning unknown.
    pub slh: Option<String>,
}

impl std::fmt::Debug for CachedCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CachedCredentials")
            .field(
                "service_token",
                &format_args!("<{} chars>", self.service_token.len()),
            )
            .field(
                "ssecurity",
                &format_args!("<{} chars>", self.ssecurity.len()),
            )
            .field("ph", &self.ph.as_ref().map(|_| "<set>"))
            .field("slh", &self.slh.as_ref().map(|_| "<set>"))
            .finish()
    }
}

impl CachedCredentials {
    /// Whether both fields the callers need are present.
    #[must_use]
    pub fn is_usable(&self) -> bool {
        !self.service_token.is_empty() && !self.ssecurity.is_empty()
    }
}

/// Something that went wrong reading the cache.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CacheError {
    /// The keychain entry is missing.
    #[error("no cached passport entity; open the vendor app once while signed in")]
    Missing,
    /// The value was not hex.
    #[error("cached passport entity is not hex")]
    NotHex,
    /// The bytes were not a plist.
    #[error("cached passport entity is not a plist: {0}")]
    NotPlist(String),
    /// The archive did not have the shape it is known to have.
    #[error("cached passport entity has an unexpected shape: {0}")]
    Shape(&'static str),
}

/// The whole cache, keyed by sid.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TokenCache {
    entries: BTreeMap<String, CachedCredentials>,
}

impl TokenCache {
    /// Looks credentials up by sid.
    #[must_use]
    pub fn get(&self, sid: &str) -> Option<&CachedCredentials> {
        self.entries.get(sid)
    }

    /// Every sid in the cache.
    pub fn sids(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }

    /// Number of cached services.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the cache is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Reads the cache out of a hex-encoded archive.
    pub fn parse_hex(hex_text: &str) -> Result<Self, CacheError> {
        let cleaned: String = hex_text.chars().filter(|c| !c.is_whitespace()).collect();
        if cleaned.len() % 2 != 0 || !cleaned.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(CacheError::NotHex);
        }
        let bytes: Vec<u8> = (0..cleaned.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&cleaned[i..i + 2], 16).unwrap_or(0))
            .collect();
        Self::parse_bytes(&bytes)
    }

    /// Reads the cache out of the archived plist bytes.
    pub fn parse_bytes(bytes: &[u8]) -> Result<Self, CacheError> {
        let value = plist::Value::from_reader(std::io::Cursor::new(bytes))
            .map_err(|error| CacheError::NotPlist(error.to_string()))?;
        Self::from_value(&value)
    }

    /// Reads the cache out of an already-parsed `NSKeyedArchiver` plist.
    pub fn from_value(value: &plist::Value) -> Result<Self, CacheError> {
        let root = value
            .as_dictionary()
            .ok_or(CacheError::Shape("root is not a dict"))?;
        let objects = root
            .get("$objects")
            .and_then(plist::Value::as_array)
            .ok_or(CacheError::Shape("no $objects"))?;

        let top = root
            .get("$top")
            .and_then(plist::Value::as_dictionary)
            .ok_or(CacheError::Shape("no $top"))?;
        let root_index = top
            .get("root")
            .and_then(plist::Value::as_uid)
            .and_then(uid_index)
            .ok_or(CacheError::Shape("no root uid"))?;
        let map = objects
            .get(root_index)
            .and_then(plist::Value::as_dictionary)
            .ok_or(CacheError::Shape("root object is not a dict"))?;

        let mut entries = BTreeMap::new();
        for (sid, reference) in keyed_pairs(map, objects)? {
            let index = reference
                .as_uid()
                .and_then(uid_index)
                .ok_or(CacheError::Shape("sid value is not a uid"))?;
            let blob = objects
                .get(index)
                .and_then(plist::Value::as_dictionary)
                .and_then(|dict| dict.get("NS.data"))
                .and_then(plist::Value::as_data)
                .ok_or(CacheError::Shape("sid value has no NS.data"))?;
            if let Ok(credentials) = Self::credentials_from_bytes(blob) {
                entries.insert(sid.clone(), credentials);
            }
        }
        Ok(Self { entries })
    }

    /// Reads one service's credentials out of their own archived plist.
    fn credentials_from_bytes(bytes: &[u8]) -> Result<CachedCredentials, CacheError> {
        let value = plist::Value::from_reader(std::io::Cursor::new(bytes))
            .map_err(|error| CacheError::NotPlist(error.to_string()))?;
        Self::credentials_from_value(&value)
    }

    /// Reads one service's credentials out of a parsed archive.
    fn credentials_from_value(value: &plist::Value) -> Result<CachedCredentials, CacheError> {
        let root = value
            .as_dictionary()
            .ok_or(CacheError::Shape("inner root"))?;
        let objects = root
            .get("$objects")
            .and_then(plist::Value::as_array)
            .ok_or(CacheError::Shape("inner objects"))?;
        let top = root
            .get("$top")
            .and_then(plist::Value::as_dictionary)
            .ok_or(CacheError::Shape("inner top"))?;
        let index = top
            .get("root")
            .and_then(plist::Value::as_uid)
            .and_then(uid_index)
            .ok_or(CacheError::Shape("inner root uid"))?;
        let record = objects
            .get(index)
            .and_then(plist::Value::as_dictionary)
            .ok_or(CacheError::Shape("inner root object"))?;

        let resolve = |name: &str| -> Option<String> {
            match record.get(name)? {
                plist::Value::Uid(uid) => objects
                    .get(uid_index(uid)?)
                    .and_then(plist::Value::as_string)
                    .map(str::to_owned),
                plist::Value::String(text) => Some(text.clone()),
                _ => None,
            }
        };

        let service_token = resolve("serviceToken").unwrap_or_default();
        let ssecurity = resolve("ssecurity").unwrap_or_default();
        if service_token.is_empty() && ssecurity.is_empty() {
            return Err(CacheError::Shape("no token or ssecurity"));
        }
        Ok(CachedCredentials {
            service_token,
            ssecurity,
            ph: resolve("ph"),
            slh: resolve("slh"),
        })
    }
}

/// Converts a plist UID into an index into `$objects`.
///
/// Takes a reference because every call site already has one from matching on a
/// borrowed value.
#[allow(clippy::trivially_copy_pass_by_ref)]
fn uid_index(uid: &plist::Uid) -> Option<usize> {
    usize::try_from(uid.get()).ok()
}

/// Yields the entries of a keyed-archive dictionary.
///
/// `NSKeyedArchiver` stores a dictionary either with plain string keys and `UID`
/// values, or as two parallel arrays under `NS.keys` and `NS.objects`. Both shapes
/// appear depending on how the archive was produced.
fn keyed_pairs<'a>(
    map: &'a plist::Dictionary,
    objects: &'a [plist::Value],
) -> Result<Vec<(String, &'a plist::Value)>, CacheError> {
    if let (Some(keys), Some(values)) = (
        map.get("NS.keys").and_then(plist::Value::as_array),
        map.get("NS.objects").and_then(plist::Value::as_array),
    ) {
        let mut pairs = Vec::with_capacity(keys.len());
        for (key, value) in keys.iter().zip(values) {
            let index = key
                .as_uid()
                .and_then(uid_index)
                .ok_or(CacheError::Shape("NS.keys entry is not a uid"))?;
            let name = objects
                .get(index)
                .and_then(plist::Value::as_string)
                .ok_or(CacheError::Shape("NS.keys entry is not a string"))?;
            pairs.push((name.to_owned(), value));
        }
        return Ok(pairs);
    }
    Ok(map
        .iter()
        .filter(|(key, _)| !key.starts_with('$'))
        .map(|(key, value)| (key.clone(), value))
        .collect())
}

/// Reads the cache from the login keychain.
#[cfg(target_os = "macos")]
pub fn load() -> Result<TokenCache, CacheError> {
    let bytes = crate::account::read_service(SERVICE)
        .map_err(|error| CacheError::NotPlist(error.to_string()))?
        .ok_or(CacheError::Missing)?;
    // The Security framework hands back the archived plist itself. The `security`
    // command line prints the same item hex-encoded, so accept both shapes.
    if bytes.starts_with(b"bplist") {
        return TokenCache::parse_bytes(&bytes);
    }
    let text = String::from_utf8(bytes).map_err(|_| CacheError::NotHex)?;
    TokenCache::parse_hex(&text)
}

/// Reports that the cache cannot be read here.
#[cfg(not(target_os = "macos"))]
pub fn load() -> Result<TokenCache, CacheError> {
    Err(CacheError::Missing)
}

#[cfg(test)]
mod tests {
    use super::*;
    use plist::{Dictionary, Uid, Value};

    /// Builds the archive shape the parser expects.
    fn archive(entries: &[(&str, &str, &str)]) -> Value {
        let mut cache = Dictionary::new();
        let mut objects: Vec<Value> = vec![Value::String("$null".to_owned())];

        for (sid, token, ssecurity) in entries {
            let mut record = Dictionary::new();
            record.insert("serviceToken".to_owned(), Value::Uid(Uid::new(2)));
            record.insert("ssecurity".to_owned(), Value::Uid(Uid::new(3)));
            record.insert("ph".to_owned(), Value::Uid(Uid::new(4)));
            let mut inner_root = Dictionary::new();
            inner_root.insert(
                "$objects".to_owned(),
                Value::Array(vec![
                    Value::String("$null".to_owned()),
                    Value::Dictionary(record),
                    Value::String((*token).to_owned()),
                    Value::String((*ssecurity).to_owned()),
                    Value::String("ph".to_owned()),
                ]),
            );
            let mut inner_top = Dictionary::new();
            inner_top.insert("root".to_owned(), Value::Uid(Uid::new(1)));
            inner_root.insert("$top".to_owned(), Value::Dictionary(inner_top));

            let mut bytes = Vec::new();
            Value::Dictionary(inner_root)
                .to_writer_binary(&mut bytes)
                .expect("serialises");

            let mut wrapper = Dictionary::new();
            wrapper.insert("NS.data".to_owned(), Value::Data(bytes));
            objects.push(Value::Dictionary(wrapper));
            let index = u64::try_from(objects.len() - 1).unwrap();
            cache.insert((*sid).to_owned(), Value::Uid(Uid::new(index)));
        }

        objects[0] = Value::Dictionary(cache);
        let mut root = Dictionary::new();
        root.insert("$objects".to_owned(), Value::Array(objects));
        let mut top = Dictionary::new();
        top.insert("root".to_owned(), Value::Uid(Uid::new(0)));
        root.insert("$top".to_owned(), Value::Dictionary(top));
        Value::Dictionary(root)
    }

    #[test]
    fn reads_every_cached_service() {
        let value = archive(&[
            ("miconnect", "token-for-lyra", "secret-for-lyra"),
            ("micloud", "token-for-cloud", "secret-for-cloud"),
        ]);
        let cache = TokenCache::from_value(&value).expect("parses");
        assert_eq!(cache.len(), 2);
        let lyra = cache.get(SID_LYRA).expect("miconnect present");
        assert_eq!(lyra.service_token, "token-for-lyra");
        assert_eq!(lyra.ssecurity, "secret-for-lyra");
        assert!(lyra.is_usable());
    }

    #[test]
    fn a_missing_service_is_simply_absent() {
        let value = archive(&[("micloud", "t", "s")]);
        let cache = TokenCache::from_value(&value).expect("parses");
        assert!(cache.get(SID_LYRA).is_none());
        assert_eq!(cache.sids().collect::<Vec<_>>(), vec!["micloud"]);
    }

    #[test]
    fn debug_output_keeps_tokens_out_of_logs() {
        let value = archive(&[("miconnect", "super-secret-token", "super-secret-ssecurity")]);
        let cache = TokenCache::from_value(&value).expect("parses");
        let rendered = format!("{:?}", cache.get(SID_LYRA).unwrap());
        assert!(!rendered.contains("super-secret-token"));
        assert!(rendered.contains("<18 chars>"), "{rendered}");
    }

    #[test]
    fn hex_is_required() {
        assert_eq!(TokenCache::parse_hex("zz"), Err(CacheError::NotHex));
        assert_eq!(TokenCache::parse_hex("abc"), Err(CacheError::NotHex));
    }

    #[test]
    fn a_plist_without_the_expected_shape_is_rejected() {
        let mut root = Dictionary::new();
        root.insert("$objects".to_owned(), Value::Array(Vec::new()));
        let result = TokenCache::from_value(&Value::Dictionary(root));
        assert!(matches!(result, Err(CacheError::Shape(_))));
    }
}

#[cfg(test)]
mod probe {
    /// Prints what the keychain actually returns, for debugging the reader.
    #[test]
    #[ignore = "reads the login keychain"]
    fn probe_keychain_shape() {
        match crate::account::read_service(super::SERVICE) {
            Ok(Some(bytes)) => {
                println!(
                    "len={} first16={:?}",
                    bytes.len(),
                    &bytes[..bytes.len().min(16)]
                );
                let text = String::from_utf8_lossy(&bytes);
                println!(
                    "is_hex_chars={}",
                    text.trim().chars().all(|c| c.is_ascii_hexdigit())
                );
            }
            Ok(None) => println!("absent"),
            Err(error) => println!("error: {error}"),
        }
    }
}
