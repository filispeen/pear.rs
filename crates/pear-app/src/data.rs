use std::collections::HashMap;
use std::path::PathBuf;

use flume::Receiver;
use pear_storage::CoverCache;
use reqwest::Client;
use tokio::runtime::Handle;
use tracing::debug;

/// Non-blocking bridge from the GPUI main thread to background Tokio I/O.
#[derive(Clone)]
pub struct UiDataClient {
    handle: Handle,
    cover_cache: CoverCache,
    http_client: Client,
}

impl UiDataClient {
    #[must_use]
    pub fn new(handle: Handle, cover_cache: CoverCache, http_client: Client) -> Self {
        Self {
            handle,
            cover_cache,
            http_client,
        }
    }

    /// Resolves a cover image URL to a local PNG path via the disk [`CoverCache`].
    #[must_use]
    pub fn fetch_cover_path(&self, url: String) -> Receiver<Option<PathBuf>> {
        let (tx, rx) = flume::bounded(1);
        if url.trim().is_empty() {
            let _ = tx.send(None);
            return rx;
        }

        let cover_cache = self.cover_cache.clone();
        let http_client = self.http_client.clone();

        self.handle.spawn(async move {
            let check_url = url.clone();
            let check_cache = cover_cache.clone();
            let existing = tokio::task::spawn_blocking(move || check_cache.get_path(&check_url))
                .await
                .ok()
                .flatten();
            if let Some(path) = existing {
                let _ = tx.send(Some(path));
                return;
            }

            let downloaded = match http_client.get(&url).send().await {
                Ok(resp) if resp.status().is_success() => match resp.bytes().await {
                    Ok(bytes) => tokio::task::spawn_blocking(move || {
                        cover_cache.put(&url, &bytes).ok().map(|c| c.path)
                    })
                    .await
                    .ok()
                    .flatten(),
                    Err(err) => {
                        debug!(%err, "failed to read cover image bytes");
                        None
                    }
                },
                Ok(resp) => {
                    debug!(status = %resp.status(), "cover image HTTP request failed");
                    None
                }
                Err(err) => {
                    debug!(%err, "cover image network request failed");
                    None
                }
            };

            let _ = tx.send(downloaded);
        });

        rx
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CoverState {
    Loading,
    Ready(PathBuf),
    Failed,
}

/// Deduplicated in-memory index of cached cover-art file paths for GPUI rendering.
#[derive(Debug, Default)]
pub struct CoverArtCache {
    entries: HashMap<String, CoverState>,
}

impl CoverArtCache {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the local PNG path if the cover art has already been loaded.
    #[must_use]
    pub fn get_ready(&self, url: &str) -> Option<&PathBuf> {
        match self.entries.get(url) {
            Some(CoverState::Ready(path)) => Some(path),
            _ => None,
        }
    }

    /// Marks `url` as loading if it has not been requested before.
    ///
    /// Returns `true` when the caller should start an async fetch.
    pub fn begin_load(&mut self, url: &str) -> bool {
        if url.trim().is_empty() || self.entries.contains_key(url) {
            return false;
        }
        self.entries.insert(url.to_owned(), CoverState::Loading);
        true
    }

    /// Records the outcome of an async cover fetch.
    pub fn finish_load(&mut self, url: String, path: Option<PathBuf>) {
        let state = match path {
            Some(local_path) => CoverState::Ready(local_path),
            None => CoverState::Failed,
        };
        self.entries.insert(url, state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_art_cache_deduplicates_and_tracks_states() {
        let mut cache = CoverArtCache::new();
        let url = "https://lh3.googleusercontent.com/sample-cover";

        assert!(!cache.begin_load("   "));
        assert!(cache.begin_load(url));
        assert!(!cache.begin_load(url));
        assert_eq!(cache.get_ready(url), None);

        let path = PathBuf::from("covers/sample.png");
        cache.finish_load(url.to_owned(), Some(path.clone()));
        assert_eq!(cache.get_ready(url), Some(&path));
        assert!(!cache.begin_load(url));

        let bad_url = "https://lh3.googleusercontent.com/missing";
        assert!(cache.begin_load(bad_url));
        cache.finish_load(bad_url.to_owned(), None);
        assert_eq!(cache.get_ready(bad_url), None);
        assert!(!cache.begin_load(bad_url));
    }
}
