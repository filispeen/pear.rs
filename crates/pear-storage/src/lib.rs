//! Локальне сховище `pear-rs`: SQLite у WAL-режимі, кеш метаданих та дисковий кеш обкладинок.

pub mod covers;
pub mod db;
pub mod error;
pub mod paths;

pub use covers::{CachedCover, CoverCache};
pub use db::{CURRENT_SCHEMA_VERSION, HistoryEntry, SavedQueueState, StorageDb};
pub use error::{StorageError, StorageResult};
pub use paths::AppPaths;
