//! One-click YouTube Music cookie import from Firefox, Zen, and LibreWolf profiles.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use rusqlite::{Connection, OpenFlags};
use thiserror::Error;
use tracing::{debug, info};

use crate::auth::{cookie_domain_priority, is_allowed_cookie_domain, is_youtube_domain};

/// A discovered Firefox-family browser profile containing a `cookies.sqlite` database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirefoxProfile {
    pub name: String,
    pub browser: String,
    pub path: PathBuf,
    pub is_default: bool,
}

/// Errors returned when discovering or importing cookies from a Firefox-family profile.
#[derive(Debug, Error)]
pub enum FirefoxCookiesError {
    #[error("no Firefox, Zen, or LibreWolf profile with cookies.sqlite was found")]
    NoProfileFound,

    #[error("profile directory does not contain cookies.sqlite: {0}")]
    MissingCookieDatabase(PathBuf),

    #[error("no active YouTube Music session (SAPISID and SID) was found in this browser profile")]
    NotSignedIn,

    #[error("failed to read Firefox cookies database: {0}")]
    Sqlite(String),

    #[error("failed to copy Firefox cookies database: {0}")]
    Io(String),
}

/// Result of importing YouTube Music cookies from a Firefox-family profile.
#[derive(Clone, PartialEq, Eq)]
pub struct FirefoxImportOutcome {
    pub profile_name: String,
    pub browser: String,
    pub cookie_header: String,
}

impl std::fmt::Debug for FirefoxImportOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FirefoxImportOutcome")
            .field("profile_name", &self.profile_name)
            .field("browser", &self.browser)
            .field("cookie_header", &"<redacted>")
            .finish()
    }
}

/// Discovers installed Firefox, Zen, and LibreWolf profiles that contain `cookies.sqlite`.
///
/// Default profiles are sorted first.
#[must_use]
pub fn discover_firefox_profiles() -> Vec<FirefoxProfile> {
    let mut profiles = Vec::new();
    for (browser, base_dir) in candidate_browser_roots() {
        let ini_path = base_dir.join("profiles.ini");
        let Ok(content) = std::fs::read_to_string(&ini_path) else {
            continue;
        };
        for profile in parse_profiles_ini(&content, &base_dir, browser) {
            if profile.path.join("cookies.sqlite").is_file()
                && !profiles.iter().any(|p: &FirefoxProfile| p.path == profile.path)
            {
                profiles.push(profile);
            }
        }
    }

    profiles.sort_by(|a, b| {
        b.is_default
            .cmp(&a.is_default)
            .then_with(|| a.browser.cmp(&b.browser))
            .then_with(|| a.name.cmp(&b.name))
    });
    profiles
}

fn candidate_browser_roots() -> Vec<(&'static str, PathBuf)> {
    let mut roots = Vec::new();

    #[cfg(target_os = "windows")]
    if let Some(appdata) = std::env::var_os("APPDATA").map(PathBuf::from) {
        roots.push(("Firefox", appdata.join("Mozilla").join("Firefox")));
        roots.push(("Zen", appdata.join("zen")));
        roots.push(("LibreWolf", appdata.join("librewolf")));
    }

    #[cfg(target_os = "linux")]
    {
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            roots.push(("Firefox", home.join(".mozilla").join("firefox")));
            roots.push((
                "Firefox (Flatpak)",
                home.join(".var/app/org.mozilla.firefox/.mozilla/firefox"),
            ));
            roots.push((
                "Firefox (Snap)",
                home.join("snap/firefox/common/.mozilla/firefox"),
            ));
            roots.push(("Zen", home.join(".zen")));
            roots.push((
                "Zen (Flatpak)",
                home.join(".var/app/app.zen_browser.zen/.zen"),
            ));
            roots.push(("LibreWolf", home.join(".librewolf")));
            roots.push((
                "LibreWolf (Flatpak)",
                home.join(".var/app/io.gitlab.librewolf-community/.librewolf"),
            ));
        }

        if is_wsl_environment() {
            append_wsl_browser_roots(Path::new("/mnt/c/Users"), &mut roots);
        }
    }

    #[cfg(target_os = "macos")]
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let app_support = home.join("Library").join("Application Support");
        roots.push(("Firefox", app_support.join("Firefox")));
        roots.push(("Zen", app_support.join("zen")));
        roots.push(("LibreWolf", app_support.join("librewolf")));
    }

    roots
}

#[cfg(target_os = "linux")]
fn is_wsl_environment() -> bool {
    std::fs::read_to_string("/proc/version")
        .map(|content| {
            let lower = content.to_ascii_lowercase();
            lower.contains("microsoft") || lower.contains("wsl")
        })
        .unwrap_or(false)
}

#[cfg(any(target_os = "linux", test))]
fn append_wsl_browser_roots(users_dir: &Path, roots: &mut Vec<(&'static str, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(users_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let user_path = entry.path();
        if !user_path.is_dir() {
            continue;
        }
        let Some(name) = user_path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if matches!(
            name.to_ascii_lowercase().as_str(),
            "all users" | "default" | "default user" | "public"
        ) {
            continue;
        }
        let roaming = user_path.join("AppData").join("Roaming");
        roots.push(("Firefox (Windows)", roaming.join("Mozilla").join("Firefox")));
        roots.push(("Zen (Windows)", roaming.join("zen")));
        roots.push(("LibreWolf (Windows)", roaming.join("librewolf")));
    }
}

#[derive(Default)]
struct RawProfileSection {
    name: Option<String>,
    path: Option<String>,
    is_relative: Option<bool>,
    is_default: bool,
}

/// Parses a Mozilla `profiles.ini` file relative to `base_dir`.
///
/// Supports `IsRelative=1` and `IsRelative=0`, section-level `Default=1`,
/// `[Install...]` `Default=<path>` overrides, and leading UTF-8 BOM.
#[must_use]
pub fn parse_profiles_ini(
    content: &str,
    base_dir: &Path,
    browser: &str,
) -> Vec<FirefoxProfile> {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut raw_profiles: Vec<RawProfileSection> = Vec::new();
    let mut install_defaults: Vec<String> = Vec::new();

    let mut in_profile = false;
    let mut in_install = false;
    let mut current = RawProfileSection::default();

    let flush = |in_profile: &mut bool,
                 current: &mut RawProfileSection,
                 raw_profiles: &mut Vec<RawProfileSection>| {
        if *in_profile {
            raw_profiles.push(std::mem::take(current));
            *in_profile = false;
        }
    };

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }

        if line.starts_with('[') && line.ends_with(']') {
            flush(&mut in_profile, &mut current, &mut raw_profiles);
            let section = &line[1..line.len() - 1];
            let lower = section.to_ascii_lowercase();
            in_profile = lower.starts_with("profile");
            in_install = lower.starts_with("install");
            continue;
        }

        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let val = val.trim();

        if in_profile {
            match key.as_str() {
                "name" if !val.is_empty() => current.name = Some(val.to_owned()),
                "path" if !val.is_empty() => current.path = Some(val.to_owned()),
                "isrelative" => current.is_relative = Some(val != "0"),
                "default" => current.is_default = val == "1",
                _ => {}
            }
        } else if in_install && key == "default" && !val.is_empty() {
            install_defaults.push(normalize_ini_path(val));
        }
    }
    flush(&mut in_profile, &mut current, &mut raw_profiles);

    raw_profiles
        .into_iter()
        .filter_map(|raw| {
            let raw_path = raw.path?;
            let normalized_raw = normalize_ini_path(&raw_path);
            let is_relative = raw.is_relative.unwrap_or(true);
            let resolved_path = if is_relative {
                join_normalized_components(base_dir, &normalized_raw)
            } else {
                resolve_absolute_ini_path(&raw_path, base_dir)
            };

            let is_install_default = install_defaults
                .iter()
                .any(|d| d.eq_ignore_ascii_case(&normalized_raw));

            let name = raw.name.unwrap_or_else(|| {
                resolved_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("default")
                    .to_owned()
            });

            Some(FirefoxProfile {
                name,
                browser: browser.to_owned(),
                path: resolved_path,
                is_default: raw.is_default || is_install_default,
            })
        })
        .collect()
}

fn normalize_ini_path(raw: &str) -> String {
    raw.trim().replace('\\', "/")
}

fn join_normalized_components(base_dir: &Path, normalized_rel: &str) -> PathBuf {
    let mut path = base_dir.to_path_buf();
    for segment in normalized_rel.split('/') {
        if !segment.is_empty() {
            path.push(segment);
        }
    }
    path
}

fn resolve_absolute_ini_path(raw_path: &str, base_dir: &Path) -> PathBuf {
    #[cfg(not(target_os = "windows"))]
    if let Some(wsl_path) = translate_windows_drive_path(raw_path, base_dir) {
        return wsl_path;
    }
    #[cfg(target_os = "windows")]
    let _ = base_dir;
    PathBuf::from(raw_path.trim())
}

#[cfg(any(not(target_os = "windows"), test))]
fn translate_windows_drive_path(raw_path: &str, base_dir: &Path) -> Option<PathBuf> {
    let trimmed = raw_path.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() < 3
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || (bytes[2] != b'\\' && bytes[2] != b'/')
    {
        return None;
    }
    // Only translate Windows drive paths when reading from a WSL `/mnt/<drive>/...` mount.
    let base_str = base_dir.to_string_lossy();
    if !base_str.starts_with("/mnt/") {
        return None;
    }
    let drive = (bytes[0] as char).to_ascii_lowercase();
    let mut path = PathBuf::from(format!("/mnt/{drive}"));
    for segment in trimmed[3..].replace('\\', "/").split('/') {
        if !segment.is_empty() {
            path.push(segment);
        }
    }
    Some(path)
}

fn infer_browser_from_path(profile_dir: &Path) -> &'static str {
    let lower = profile_dir.to_string_lossy().to_ascii_lowercase();
    if lower.contains("librewolf") {
        "LibreWolf"
    } else if lower.contains("/.zen/")
        || lower.contains("\\zen\\")
        || lower.contains("/zen/")
        || lower.contains("zen_browser")
    {
        "Zen"
    } else {
        "Firefox"
    }
}

/// Imports YouTube Music cookies from a specific Firefox profile directory, or
/// auto-discovers profiles (default first) when `profile_path` is `None`.
pub fn import_firefox_cookies(
    profile_path: Option<&Path>,
) -> Result<FirefoxImportOutcome, FirefoxCookiesError> {
    if let Some(path) = profile_path {
        let cookie_header = read_firefox_cookies_from_profile(path)?;
        let discovered = discover_firefox_profiles();
        let (profile_name, browser) = discovered
            .into_iter()
            .find(|p| p.path == path)
            .map(|p| (p.name, p.browser))
            .unwrap_or_else(|| {
                let fallback_name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("profile")
                    .to_owned();
                let fallback_browser = infer_browser_from_path(path).to_owned();
                (fallback_name, fallback_browser)
            });
        info!(
            browser = %browser,
            profile = %profile_name,
            "Imported YouTube Music cookies from specified Firefox-family profile"
        );
        return Ok(FirefoxImportOutcome {
            profile_name,
            browser,
            cookie_header,
        });
    }

    let profiles = discover_firefox_profiles();
    if profiles.is_empty() {
        return Err(FirefoxCookiesError::NoProfileFound);
    }

    let mut first_unexpected_err: Option<FirefoxCookiesError> = None;
    for profile in profiles {
        match read_firefox_cookies_from_profile(&profile.path) {
            Ok(cookie_header) => {
                info!(
                    browser = %profile.browser,
                    profile = %profile.name,
                    "Imported YouTube Music cookies from discovered Firefox-family profile"
                );
                return Ok(FirefoxImportOutcome {
                    profile_name: profile.name,
                    browser: profile.browser,
                    cookie_header,
                });
            }
            Err(FirefoxCookiesError::NotSignedIn) => {
                debug!(
                    browser = %profile.browser,
                    profile = %profile.name,
                    "Firefox-family profile has no active YouTube Music session"
                );
            }
            Err(err) => {
                debug!(
                    browser = %profile.browser,
                    profile = %profile.name,
                    error = %err,
                    "Firefox-family profile failed during cookie import"
                );
                if first_unexpected_err.is_none() {
                    first_unexpected_err = Some(err);
                }
            }
        }
    }

    Err(first_unexpected_err.unwrap_or(FirefoxCookiesError::NotSignedIn))
}

/// Safely copies `cookies.sqlite` (and optional WAL file) from `profile_dir` into
/// a temporary directory, recovers any pending WAL frames on the isolated copy,
/// and extracts a filtered YouTube Music `Cookie` header.
pub fn read_firefox_cookies_from_profile(
    profile_dir: &Path,
) -> Result<String, FirefoxCookiesError> {
    let now_unix = Timestamp::now().as_second();
    read_firefox_cookies_from_profile_at(profile_dir, now_unix)
}

fn read_firefox_cookies_from_profile_at(
    profile_dir: &Path,
    now_unix: i64,
) -> Result<String, FirefoxCookiesError> {
    let src_db = profile_dir.join("cookies.sqlite");
    if !src_db.is_file() {
        return Err(FirefoxCookiesError::MissingCookieDatabase(
            profile_dir.to_path_buf(),
        ));
    }

    let temp_dir = tempfile::Builder::new()
        .prefix("pear-ff-cookies-")
        .tempdir()
        .map_err(|err| FirefoxCookiesError::Io(err.to_string()))?;

    let dst_db = temp_dir.path().join("cookies.sqlite");
    std::fs::copy(&src_db, &dst_db).map_err(|err| FirefoxCookiesError::Io(err.to_string()))?;

    // Copy WAL if present so uncheckpointed cookies from a live Firefox session are visible.
    // Intentionally skip `cookies.sqlite-shm` because it is memory-mapped/locked by live
    // Firefox on Windows and its index state belongs to the live process; SQLite cleanly
    // rebuilds `-shm` in our isolated TempDir when opened read-write.
    let src_wal = profile_dir.join("cookies.sqlite-wal");
    if src_wal.is_file() {
        let dst_wal = temp_dir.path().join("cookies.sqlite-wal");
        std::fs::copy(&src_wal, &dst_wal)
            .map_err(|err| FirefoxCookiesError::Io(err.to_string()))?;
    }

    let conn = Connection::open_with_flags(
        &dst_db,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|err| FirefoxCookiesError::Sqlite(err.to_string()))?;

    conn.execute_batch("PRAGMA query_only = ON;")
        .map_err(|err| FirefoxCookiesError::Sqlite(err.to_string()))?;

    let rows = query_moz_cookies(&conn)?;
    assemble_firefox_cookie_header(&rows, now_unix)
}

#[derive(Debug)]
struct MozCookieRow {
    host: String,
    name: String,
    value: String,
    expiry: i64,
    path: String,
    origin_attributes: String,
}

fn query_moz_cookies(conn: &Connection) -> Result<Vec<MozCookieRow>, FirefoxCookiesError> {
    let sql_with_origin = "SELECT host, name, value, expiry, path, originAttributes \
                           FROM moz_cookies \
                           WHERE host LIKE '%youtube.com' OR host LIKE '%google.com'";
    if let Ok(mut stmt) = conn.prepare(sql_with_origin) {
        let mapped = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                ))
            })
            .map_err(|err| FirefoxCookiesError::Sqlite(err.to_string()))?;

        return collect_moz_rows(mapped);
    }

    let sql_with_path = "SELECT host, name, value, expiry, path \
                         FROM moz_cookies \
                         WHERE host LIKE '%youtube.com' OR host LIKE '%google.com'";
    if let Ok(mut stmt) = conn.prepare(sql_with_path) {
        let mapped = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    None::<String>,
                ))
            })
            .map_err(|err| FirefoxCookiesError::Sqlite(err.to_string()))?;

        return collect_moz_rows(mapped);
    }

    let sql_minimal = "SELECT host, name, value, expiry \
                       FROM moz_cookies \
                       WHERE host LIKE '%youtube.com' OR host LIKE '%google.com'";
    let mut stmt = conn
        .prepare(sql_minimal)
        .map_err(|err| FirefoxCookiesError::Sqlite(err.to_string()))?;
    let mapped = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<i64>>(3)?,
                None::<String>,
                None::<String>,
            ))
        })
        .map_err(|err| FirefoxCookiesError::Sqlite(err.to_string()))?;

    collect_moz_rows(mapped)
}

type RawMozTuple = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<i64>,
    Option<String>,
    Option<String>,
);

fn collect_moz_rows<I>(iter: I) -> Result<Vec<MozCookieRow>, FirefoxCookiesError>
where
    I: IntoIterator<Item = rusqlite::Result<RawMozTuple>>,
{
    let mut rows = Vec::new();
    for item in iter {
        let (host, name, value, expiry, path, origin_attributes) =
            item.map_err(|err| FirefoxCookiesError::Sqlite(err.to_string()))?;
        let (Some(host), Some(name), Some(value)) = (host, name, value) else {
            continue;
        };
        rows.push(MozCookieRow {
            host,
            name,
            value,
            expiry: expiry.unwrap_or(0),
            path: path.unwrap_or_else(|| "/".to_owned()),
            origin_attributes: origin_attributes.unwrap_or_default(),
        });
    }
    Ok(rows)
}

fn assemble_firefox_cookie_header(
    rows: &[MozCookieRow],
    now_unix: i64,
) -> Result<String, FirefoxCookiesError> {
    // Priority tuple: (is_default_first_party_jar, domain_priority)
    let mut dedup: BTreeMap<String, ((u8, u8), String)> = BTreeMap::new();
    let mut has_youtube_sapisid = false;
    let mut has_youtube_sid = false;

    for row in rows {
        if !is_allowed_cookie_domain(&row.host) {
            continue;
        }
        // Exclude Total Cookie Protection (dFPI) third-party partitioned cookies.
        if row.origin_attributes.contains("partitionKey=") {
            continue;
        }
        // Firefox stores `expiry` as Unix seconds (0 = session cookie).
        if row.expiry > 0 && row.expiry < now_unix {
            continue;
        }
        if !row.path.is_empty() && row.path != "/" {
            continue;
        }
        let name = row.name.trim();
        let value = row.value.trim();
        if name.is_empty()
            || value.is_empty()
            || name.contains(';')
            || name.contains('\r')
            || name.contains('\n')
            || value.contains('\r')
            || value.contains('\n')
        {
            continue;
        }

        if is_youtube_domain(&row.host) {
            if name == "SAPISID" || name == "__Secure-3PAPISID" {
                has_youtube_sapisid = true;
            }
            if name == "SID" || name == "__Secure-3PSID" {
                has_youtube_sid = true;
            }
        }

        let jar_prio = u8::from(row.origin_attributes.trim().is_empty());
        let domain_prio = cookie_domain_priority(&row.host);
        let prio = (jar_prio, domain_prio);

        match dedup.get(name) {
            Some((existing_prio, _)) if *existing_prio >= prio => {}
            _ => {
                dedup.insert(name.to_owned(), (prio, value.to_owned()));
            }
        }
    }

    if !has_youtube_sapisid || !has_youtube_sid {
        return Err(FirefoxCookiesError::NotSignedIn);
    }

    let header = dedup
        .into_iter()
        .map(|(name, (_, value))| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("; ");

    Ok(header)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_profiles_ini_handles_relative_absolute_defaults_and_bom() {
        let base = PathBuf::from("/home/tester/.mozilla/firefox");
        let ini = "\u{feff}\
[Install4F96D1932A9F858E]
Default=Profiles/zen-main.default-release
Locked=1

[Profile0]
Name=default
IsRelative=1
Path=Profiles/abc123.default
Default=1

[Profile1]
Name=work
IsRelative=0
Path=/opt/ff-profiles/work

[Profile2]
Name=release
IsRelative=1
Path=Profiles\\zen-main.default-release
";

        let profiles = parse_profiles_ini(ini, &base, "Firefox");
        assert_eq!(profiles.len(), 3);

        assert_eq!(profiles[0].name, "default");
        assert_eq!(profiles[0].path, base.join("Profiles").join("abc123.default"));
        assert!(profiles[0].is_default);

        assert_eq!(profiles[1].name, "work");
        assert_eq!(profiles[1].path, PathBuf::from("/opt/ff-profiles/work"));
        assert!(!profiles[1].is_default);

        assert_eq!(profiles[2].name, "release");
        assert_eq!(
            profiles[2].path,
            base.join("Profiles").join("zen-main.default-release")
        );
        assert!(profiles[2].is_default);
    }

    #[test]
    fn translate_windows_drive_path_converts_under_wsl_mount() {
        let wsl_base = Path::new("/mnt/c/Users/Alice/AppData/Roaming/Mozilla/Firefox");
        let translated = translate_windows_drive_path(r"D:\Profiles\MyFF", wsl_base);
        assert_eq!(translated, Some(PathBuf::from("/mnt/d/Profiles/MyFF")));

        let linux_base = Path::new("/home/alice/.mozilla/firefox");
        assert_eq!(
            translate_windows_drive_path(r"D:\Profiles\MyFF", linux_base),
            None
        );
    }

    fn create_synthetic_cookies_db(
        dir: &Path,
        wal_mode: bool,
        rows: &[(&str, &str, &str, i64, &str, &str)],
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db_path = dir.join("cookies.sqlite");
        let conn = Connection::open(&db_path)?;
        if wal_mode {
            conn.execute_batch("PRAGMA journal_mode = WAL;")?;
        }
        conn.execute(
            "CREATE TABLE moz_cookies (
                id INTEGER PRIMARY KEY,
                originAttributes TEXT NOT NULL DEFAULT '',
                name TEXT,
                value TEXT,
                host TEXT,
                path TEXT,
                expiry INTEGER
            )",
            [],
        )?;
        for (host, name, value, expiry, path, origin_attrs) in rows {
            conn.execute(
                "INSERT INTO moz_cookies (host, name, value, expiry, path, originAttributes)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![host, name, value, expiry, path, origin_attrs],
            )?;
        }
        Ok(())
    }

    #[test]
    fn read_firefox_cookies_filters_expired_lookalikes_partitioned_and_deduplicates()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let now = 1_700_000_000_i64;
        create_synthetic_cookies_db(
            dir.path(),
            false,
            &[
                (".youtube.com", "SAPISID", "yt_sapisid", now + 3600, "/", ""),
                (
                    "music.youtube.com",
                    "SAPISID",
                    "music_sapisid",
                    now + 3600,
                    "/",
                    "",
                ),
                (
                    ".youtube.com",
                    "SAPISID",
                    "partitioned_sapisid",
                    now + 3600,
                    "/",
                    "^partitionKey=(https,example.com)",
                ),
                (
                    "music.youtube.com",
                    "SAPISID",
                    "container_sapisid",
                    now + 3600,
                    "/",
                    "^userContextId=2",
                ),
                (".youtube.com", "SID", "yt_sid", 0, "/", ""),
                (".google.com", "HSID", "google_hsid", now + 3600, "/", ""),
                (".youtube.com", "EXPIRED", "old_val", now - 10, "/", ""),
                ("evil-youtube.com", "BAD", "evil_val", now + 3600, "/", ""),
                (
                    "youtube.com.evil.org",
                    "BAD2",
                    "evil_val2",
                    now + 3600,
                    "/",
                    "",
                ),
                (
                    ".youtube.com",
                    "SUBPATH",
                    "skip_me",
                    now + 3600,
                    "/embed",
                    "",
                ),
            ],
        )?;

        let header = read_firefox_cookies_from_profile_at(dir.path(), now)?;
        assert!(header.contains("SAPISID=music_sapisid"));
        assert!(!header.contains("yt_sapisid"));
        assert!(!header.contains("partitioned_sapisid"));
        assert!(!header.contains("container_sapisid"));
        assert!(header.contains("SID=yt_sid"));
        assert!(header.contains("HSID=google_hsid"));
        assert!(!header.contains("EXPIRED="));
        assert!(!header.contains("BAD="));
        assert!(!header.contains("BAD2="));
        assert!(!header.contains("SUBPATH="));
        Ok(())
    }

    #[test]
    fn read_firefox_cookies_recovers_live_wal_and_tolerates_null_rows()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let now = 1_700_000_000_i64;
        let db_path = dir.path().join("cookies.sqlite");
        // Keep connection open in WAL mode (simulating a running Firefox process
        // with uncheckpointed cookies sitting in `cookies.sqlite-wal`).
        let live_conn = Connection::open(&db_path)?;
        live_conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;")?;
        live_conn.execute(
            "CREATE TABLE moz_cookies (
                id INTEGER PRIMARY KEY,
                originAttributes TEXT,
                name TEXT,
                value TEXT,
                host TEXT,
                path TEXT,
                expiry INTEGER
            )",
            [],
        )?;
        live_conn.execute(
            "INSERT INTO moz_cookies (host, name, value, expiry, path, originAttributes)
             VALUES ('.youtube.com', NULL, 'bad', ?1, '/', '')",
            rusqlite::params![now + 3600],
        )?;
        live_conn.execute(
            "INSERT INTO moz_cookies (host, name, value, expiry, path, originAttributes)
             VALUES ('.youtube.com', 'SAPISID', 'wal_sapisid', NULL, '/', '')",
            [],
        )?;
        live_conn.execute(
            "INSERT INTO moz_cookies (host, name, value, expiry, path, originAttributes)
             VALUES ('.youtube.com', 'SID', 'wal_sid', ?1, '/', '')",
            rusqlite::params![now + 3600],
        )?;

        let header = read_firefox_cookies_from_profile_at(dir.path(), now)?;
        assert!(header.contains("SAPISID=wal_sapisid"));
        assert!(header.contains("SID=wal_sid"));
        drop(live_conn);
        Ok(())
    }

    #[test]
    fn read_firefox_cookies_requires_both_sapisid_and_sid() -> Result<(), Box<dyn std::error::Error>>
    {
        let now = 1_700_000_000_i64;

        let dir_no_sapisid = tempfile::tempdir()?;
        create_synthetic_cookies_db(
            dir_no_sapisid.path(),
            false,
            &[(".youtube.com", "SID", "only_sid", now + 3600, "/", "")],
        )?;
        assert!(matches!(
            read_firefox_cookies_from_profile_at(dir_no_sapisid.path(), now),
            Err(FirefoxCookiesError::NotSignedIn)
        ));

        let dir_no_sid = tempfile::tempdir()?;
        create_synthetic_cookies_db(
            dir_no_sid.path(),
            false,
            &[(".youtube.com", "SAPISID", "only_sapi", now + 3600, "/", "")],
        )?;
        assert!(matches!(
            read_firefox_cookies_from_profile_at(dir_no_sid.path(), now),
            Err(FirefoxCookiesError::NotSignedIn)
        ));

        Ok(())
    }

    #[test]
    fn read_firefox_cookies_returns_missing_db_error_for_empty_dir()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let err = read_firefox_cookies_from_profile_at(dir.path(), 1_700_000_000);
        assert!(matches!(err, Err(FirefoxCookiesError::MissingCookieDatabase(_))));
        Ok(())
    }

    #[test]
    fn read_firefox_cookies_supports_minimal_four_column_moz_cookies_schema()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let db_path = dir.path().join("cookies.sqlite");
        let conn = Connection::open(&db_path)?;
        conn.execute(
            "CREATE TABLE moz_cookies (host TEXT, name TEXT, value TEXT, expiry INTEGER)",
            [],
        )?;
        conn.execute(
            "INSERT INTO moz_cookies (host, name, value, expiry) VALUES ('.youtube.com', '__Secure-3PAPISID', 'sec_val', 0)",
            [],
        )?;
        conn.execute(
            "INSERT INTO moz_cookies (host, name, value, expiry) VALUES ('.youtube.com', '__Secure-3PSID', 'sec_sid', 0)",
            [],
        )?;
        drop(conn);

        let header = read_firefox_cookies_from_profile_at(dir.path(), 1_700_000_000)?;
        assert!(header.contains("__Secure-3PAPISID=sec_val"));
        assert!(header.contains("__Secure-3PSID=sec_sid"));
        Ok(())
    }

    #[test]
    fn debug_redacts_firefox_import_cookie_header() {
        let outcome = FirefoxImportOutcome {
            profile_name: "default".to_owned(),
            browser: "Firefox".to_owned(),
            cookie_header: "SAPISID=super_secret_token; SID=another_secret".to_owned(),
        };
        let debug = format!("{outcome:?}");
        assert!(debug.contains("<redacted>"));
        assert!(!debug.contains("super_secret_token"));
        assert!(!debug.contains("another_secret"));
    }
}
