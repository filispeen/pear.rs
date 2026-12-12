//! Local storage for `pear-rs`: SQLite in WAL mode, metadata cache, cover art, configuration, and system keyring.

pub mod config_store;
pub mod covers;
pub mod db;
pub mod error;
pub mod paths;
pub mod secrets;

pub use config_store::ConfigStore;
pub use covers::{CachedCover, CoverCache};
pub use db::{CURRENT_SCHEMA_VERSION, HistoryEntry, PendingScrobble, SavedQueueState, StorageDb};
pub use error::{StorageError, StorageResult};
pub use paths::{AppPaths, BOTGUARD_BIN_NAME};
pub use secrets::{
    KEYRING_SERVICE, MemorySecretStore, SECRET_LASTFM_SESSION, SECRET_LISTENBRAINZ_TOKEN,
    SECRET_YTM_COOKIES, SECRET_YTM_OAUTH_TOKEN, SecretStore, SecretVault, SystemSecretStore,
};
