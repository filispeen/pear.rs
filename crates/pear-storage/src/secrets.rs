use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use serde::Serialize;
use serde::de::DeserializeOwned;
use tracing::{debug, trace};

use crate::error::{StorageError, StorageResult};

/// Application service name in the system secret store.
pub const KEYRING_SERVICE: &str = "org.pear-rs.pear-rs";

/// Standard secret keys (stored exclusively in the system keyring, never on disk).
pub const SECRET_YTM_OAUTH_TOKEN: &str = "ytm_oauth_token";
pub const SECRET_YTM_COOKIES: &str = "ytm_cookies";
pub const SECRET_LASTFM_SESSION: &str = "lastfm_session";
pub const SECRET_LISTENBRAINZ_TOKEN: &str = "listenbrainz_token";

/// Abstraction for a secure secret store (system keyring or in-memory for tests).
pub trait SecretStore: Send + Sync {
    fn set_secret(&self, key: &str, value: &str) -> StorageResult<()>;
    fn get_secret(&self, key: &str) -> StorageResult<Option<String>>;
    fn delete_secret(&self, key: &str) -> StorageResult<()>;
}

/// Typed wrapper over [`SecretStore`] for OAuth tokens, cookies, and plugin API keys.
#[derive(Clone)]
pub struct SecretVault {
    store: Arc<dyn SecretStore>,
}

impl SecretVault {
    /// Creates a store backed by the OS system keyring
    /// (Windows Credential Manager / macOS Keychain / Linux `oo7` Secret Service).
    #[must_use]
    pub fn system() -> Self {
        Self::with_store(Arc::new(SystemSecretStore::new(KEYRING_SERVICE)))
    }

    /// Creates an isolated in-memory store for tests without touching the OS.
    #[must_use]
    pub fn in_memory() -> Self {
        Self::with_store(Arc::new(MemorySecretStore::default()))
    }

    /// Creates a store with a custom [`SecretStore`] implementation.
    #[must_use]
    pub fn with_store(store: Arc<dyn SecretStore>) -> Self {
        Self { store }
    }

    /// Stores a string secret under `key`.
    pub fn set(&self, key: &str, value: &str) -> StorageResult<()> {
        let key = validate_key(key)?;
        self.store.set_secret(key, value)
    }

    /// Reads a string secret by `key` (`Ok(None)` if not present).
    pub fn get(&self, key: &str) -> StorageResult<Option<String>> {
        let key = validate_key(key)?;
        self.store.get_secret(key)
    }

    /// Deletes a secret by `key` (idempotent if already absent).
    pub fn delete(&self, key: &str) -> StorageResult<()> {
        let key = validate_key(key)?;
        self.store.delete_secret(key)
    }

    /// Serializes a struct to JSON and saves it in the system keyring.
    pub fn set_json<T: Serialize>(&self, key: &str, value: &T) -> StorageResult<()> {
        let encoded = serde_json::to_string(value)?;
        self.set(key, &encoded)
    }

    /// Reads and deserializes a JSON struct from the system keyring.
    pub fn get_json<T: DeserializeOwned>(&self, key: &str) -> StorageResult<Option<T>> {
        let Some(raw) = self.get(key)? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_str(&raw)?))
    }

    pub fn set_ytm_oauth_token(&self, token_json: &str) -> StorageResult<()> {
        self.set(SECRET_YTM_OAUTH_TOKEN, token_json)
    }

    pub fn get_ytm_oauth_token(&self) -> StorageResult<Option<String>> {
        self.get(SECRET_YTM_OAUTH_TOKEN)
    }

    pub fn clear_ytm_oauth_token(&self) -> StorageResult<()> {
        self.delete(SECRET_YTM_OAUTH_TOKEN)
    }

    pub fn set_ytm_cookies(&self, cookie_header: &str) -> StorageResult<()> {
        self.set(SECRET_YTM_COOKIES, cookie_header)
    }

    pub fn get_ytm_cookies(&self) -> StorageResult<Option<String>> {
        self.get(SECRET_YTM_COOKIES)
    }

    pub fn clear_ytm_cookies(&self) -> StorageResult<()> {
        self.delete(SECRET_YTM_COOKIES)
    }
}

/// [`SecretStore`] implementation backed by the native OS system keyring.
#[derive(Debug, Clone)]
pub struct SystemSecretStore {
    service: String,
}

impl SystemSecretStore {
    #[must_use]
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }
}

#[cfg(not(target_os = "linux"))]
impl SecretStore for SystemSecretStore {
    fn set_secret(&self, key: &str, value: &str) -> StorageResult<()> {
        let entry = keyring::Entry::new(&self.service, key)
            .map_err(|err| StorageError::Keyring(err.to_string()))?;
        entry
            .set_password(value)
            .map_err(|err| StorageError::Keyring(err.to_string()))?;
        debug!(service = %self.service, key, "saved secret to system keyring");
        Ok(())
    }

    fn get_secret(&self, key: &str) -> StorageResult<Option<String>> {
        let entry = keyring::Entry::new(&self.service, key)
            .map_err(|err| StorageError::Keyring(err.to_string()))?;
        match entry.get_password() {
            Ok(secret) => {
                trace!(service = %self.service, key, "read secret from system keyring");
                Ok(Some(secret))
            }
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(StorageError::Keyring(err.to_string())),
        }
    }

    fn delete_secret(&self, key: &str) -> StorageResult<()> {
        let entry = keyring::Entry::new(&self.service, key)
            .map_err(|err| StorageError::Keyring(err.to_string()))?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => {
                debug!(service = %self.service, key, "deleted secret from system keyring");
                Ok(())
            }
            Err(err) => Err(StorageError::Keyring(err.to_string())),
        }
    }
}

#[cfg(target_os = "linux")]
impl SecretStore for SystemSecretStore {
    fn set_secret(&self, key: &str, value: &str) -> StorageResult<()> {
        let service = self.service.clone();
        let key_owned = key.to_owned();
        let value_owned = value.to_owned();
        run_linux_oo7(async move {
            let keyring = oo7::Keyring::new()
                .await
                .map_err(|err| StorageError::Keyring(err.to_string()))?;
            let attrs = [
                ("service", service.as_str()),
                ("account", key_owned.as_str()),
            ];
            let label = format!("pear-rs: {key_owned}");
            keyring
                .create_item(&label, &attrs, value_owned.as_bytes(), true)
                .await
                .map_err(|err| StorageError::Keyring(err.to_string()))?;
            debug!(service = %service, key = %key_owned, "saved secret to oo7 keyring");
            Ok(())
        })
    }

    fn get_secret(&self, key: &str) -> StorageResult<Option<String>> {
        let service = self.service.clone();
        let key_owned = key.to_owned();
        run_linux_oo7(async move {
            let keyring = oo7::Keyring::new()
                .await
                .map_err(|err| StorageError::Keyring(err.to_string()))?;
            let attrs = [
                ("service", service.as_str()),
                ("account", key_owned.as_str()),
            ];
            let items = keyring
                .search_items(&attrs)
                .await
                .map_err(|err| StorageError::Keyring(err.to_string()))?;
            let Some(item) = items.into_iter().next() else {
                return Ok(None);
            };
            let secret = item
                .secret()
                .await
                .map_err(|err| StorageError::Keyring(err.to_string()))?;
            let text = String::from_utf8(secret.to_vec()).map_err(|err| {
                StorageError::InvalidData(format!("secret in keyring is not valid UTF-8: {err}"))
            })?;
            trace!(service = %service, key = %key_owned, "read secret from oo7 keyring");
            Ok(Some(text))
        })
    }

    fn delete_secret(&self, key: &str) -> StorageResult<()> {
        let service = self.service.clone();
        let key_owned = key.to_owned();
        run_linux_oo7(async move {
            let keyring = oo7::Keyring::new()
                .await
                .map_err(|err| StorageError::Keyring(err.to_string()))?;
            let attrs = [
                ("service", service.as_str()),
                ("account", key_owned.as_str()),
            ];
            keyring
                .delete(&attrs)
                .await
                .map_err(|err| StorageError::Keyring(err.to_string()))?;
            debug!(service = %service, key = %key_owned, "deleted secret from oo7 keyring");
            Ok(())
        })
    }
}

#[cfg(target_os = "linux")]
fn run_linux_oo7<F, T>(fut: F) -> StorageResult<T>
where
    F: std::future::Future<Output = StorageResult<T>> + Send + 'static,
    T: Send + 'static,
{
    let run = move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(StorageError::Io)?;
        rt.block_on(fut)
    };

    if tokio::runtime::Handle::try_current().is_ok() {
        std::thread::spawn(run)
            .join()
            .map_err(|_| StorageError::Keyring("oo7 keyring worker thread panicked".to_owned()))?
    } else {
        run()
    }
}

/// Isolated in-memory secret store for tests (never writes to disk).
#[derive(Debug, Default)]
pub struct MemorySecretStore {
    entries: Mutex<BTreeMap<String, String>>,
}

impl SecretStore for MemorySecretStore {
    fn set_secret(&self, key: &str, value: &str) -> StorageResult<()> {
        let mut guard = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        guard.insert(key.to_owned(), value.to_owned());
        Ok(())
    }

    fn get_secret(&self, key: &str) -> StorageResult<Option<String>> {
        let guard = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(guard.get(key).cloned())
    }

    fn delete_secret(&self, key: &str) -> StorageResult<()> {
        let mut guard = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        guard.remove(key);
        Ok(())
    }
}

fn validate_key(key: &str) -> StorageResult<&str> {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return Err(StorageError::InvalidData(
            "secret key cannot be empty".to_owned(),
        ));
    }
    Ok(trimmed)
}

#[cfg(test)]
mod tests {
    use serde::{Deserialize, Serialize};

    use super::*;

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    struct OAuthPayload {
        access_token: String,
        refresh_token: String,
    }

    #[test]
    fn vault_stores_reads_updates_and_deletes_secrets() -> StorageResult<()> {
        let vault = SecretVault::in_memory();
        assert_eq!(vault.get_ytm_cookies()?, None);

        vault.set_ytm_cookies("SAPISID=abc; SID=xyz")?;
        assert_eq!(vault.get_ytm_cookies()?.as_deref(), Some("SAPISID=abc; SID=xyz"));

        vault.clear_ytm_cookies()?;
        assert_eq!(vault.get_ytm_cookies()?, None);
        // Repeated deletion is idempotent.
        vault.clear_ytm_cookies()?;

        let payload = OAuthPayload {
            access_token: "ya29.test".to_owned(),
            refresh_token: "1//refresh".to_owned(),
        };
        vault.set_json(SECRET_YTM_OAUTH_TOKEN, &payload)?;
        assert_eq!(vault.get_json::<OAuthPayload>(SECRET_YTM_OAUTH_TOKEN)?, Some(payload));

        assert!(matches!(vault.set("   ", "x"), Err(StorageError::InvalidData(_))));
        Ok(())
    }
}
