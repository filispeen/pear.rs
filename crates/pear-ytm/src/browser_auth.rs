//! Native YouTube Music sign-in via a temporary Chromium browser profile and
//! the Chrome DevTools Protocol (CDP) over localhost WebSocket.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use jiff::Timestamp;
use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;
use tempfile::TempDir;
use thiserror::Error;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use tokio::sync::watch;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::auth::{cookie_domain_priority, is_allowed_cookie_domain, is_youtube_domain, sha1_digest};

/// Google sign-in URL that redirects straight into YouTube Music after login.
pub const YTM_SIGN_IN_URL: &str = "https://accounts.google.com/ServiceLogin?service=youtube&continue=https%3A%2F%2Fmusic.youtube.com%2F";

/// Default maximum time to wait for the user to complete sign-in.
pub const DEFAULT_SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);

/// Default interval between CDP `Storage.getCookies` polls.
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Interval between Phase 1 `Default/History` probes that detect when Google
/// Sign-In has redirected into `https://music.youtube.com/`.
const PHASE1_HISTORY_POLL_INTERVAL: Duration = Duration::from_millis(750);

/// Delay after detecting the `https://music.youtube.com/` redirect before
/// asking the Phase 1 browser window to close gracefully so all auth cookies
/// finish settling.
const PHASE1_POST_LOGIN_SETTLE: Duration = Duration::from_millis(2500);

/// Brief delay after the interactive browser closes so Windows/Chromium finishes
/// releasing SingletonLock and flushing the SQLite cookie journal.
const PHASE1_FLUSH_SETTLE: Duration = Duration::from_millis(250);

/// Maximum time spent reading persisted cookies from the headless CDP instance.
const HEADLESS_EXTRACT_TIMEOUT: Duration = Duration::from_secs(3);

/// Poll interval for the headless CDP cookie extraction phase.
const HEADLESS_POLL_INTERVAL: Duration = Duration::from_millis(200);

const DEVTOOLS_PORT_WAIT_TIMEOUT: Duration = Duration::from_secs(10);
const DEVTOOLS_PORT_POLL_INTERVAL: Duration = Duration::from_millis(100);
const WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DISCONNECT_EXIT_GRACE: Duration = Duration::from_millis(400);
const GRACEFUL_CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_HTTP_HEADER_BYTES: usize = 16 * 1024;
const MAX_WS_FRAME_BYTES: usize = 16 * 1024 * 1024;
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// Environment variable overriding the Chromium browser executable used for sign-in.
pub const ENV_AUTH_BROWSER: &str = "PEAR_AUTH_BROWSER";

/// A discovered Chromium-based browser capable of `--app` and CDP remote debugging.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChromiumBrowser {
    pub name: String,
    pub executable: PathBuf,
    pub is_windows_under_wsl: bool,
}

/// Errors that can occur during CDP browser sign-in.
#[derive(Debug, Error)]
pub enum BrowserAuthError {
    #[error("no supported Chromium browser (Edge, Chrome, Brave, Chromium, Vivaldi) was found")]
    NoBrowserFound,

    #[error("failed to launch browser process: {0}")]
    LaunchFailed(String),

    #[error("timed out waiting for browser DevTools debugging port")]
    DevToolsPortTimeout,

    #[error("browser DevTools protocol error: {0}")]
    Protocol(String),

    #[error("browser sign-in was cancelled")]
    Cancelled,

    #[error("browser window was closed before sign-in completed")]
    WindowClosed,

    #[error("browser sign-in timed out")]
    Timeout,

    #[error("browser auth I/O error: {0}")]
    Io(String),
}

/// Result of a successful CDP browser sign-in.
#[derive(Clone, PartialEq, Eq)]
pub struct BrowserAuthOutcome {
    pub browser_name: String,
    pub cookie_header: String,
}

impl std::fmt::Debug for BrowserAuthOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserAuthOutcome")
            .field("browser_name", &self.browser_name)
            .field("cookie_header", &"<redacted>")
            .finish()
    }
}

/// A single cookie returned by CDP `Storage.getCookies`.
#[derive(Clone, Deserialize)]
pub struct CdpCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub expires: Option<f64>,
}

impl std::fmt::Debug for CdpCookie {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CdpCookie")
            .field("name", &self.name)
            .field("value", &"<redacted>")
            .field("domain", &self.domain)
            .field("path", &self.path)
            .field("expires", &self.expires)
            .finish()
    }
}

/// Discovers installed Chromium-based browsers suitable for CDP sign-in.
///
/// Honors `PEAR_AUTH_BROWSER` first when set. On Windows checks standard install
/// paths for Edge, Chrome, Brave, and Vivaldi plus `PATH`. On Linux checks `PATH`
/// and falls back to Windows binaries under `/mnt/c` when running inside WSL.
#[must_use]
pub fn discover_chromium_browsers() -> Vec<ChromiumBrowser> {
    let env_override = std::env::var(ENV_AUTH_BROWSER).ok();
    let path_var = std::env::var_os("PATH");
    let is_wsl = detect_wsl();
    discover_chromium_browsers_inner(env_override.as_deref(), path_var.as_deref(), is_wsl)
}

fn discover_chromium_browsers_inner(
    env_override: Option<&str>,
    path_var: Option<&std::ffi::OsStr>,
    is_wsl: bool,
) -> Vec<ChromiumBrowser> {
    let mut found = Vec::new();

    if let Some(raw) = env_override.map(str::trim).filter(|s| !s.is_empty()) {
        let candidate = PathBuf::from(raw);
        let resolved = if candidate.is_file() {
            Some(candidate)
        } else {
            find_in_path(raw, path_var)
        };
        if let Some(exe) = resolved {
            let is_win_wsl = is_wsl && is_wsl_windows_mount_path(&exe);
            push_unique(
                &mut found,
                ChromiumBrowser {
                    name: infer_browser_name(&exe),
                    executable: exe,
                    is_windows_under_wsl: is_win_wsl,
                },
            );
        } else {
            warn!(
                env_var = ENV_AUTH_BROWSER,
                "configured browser override executable was not found"
            );
        }
    }

    #[cfg(target_os = "windows")]
    {
        discover_windows_browsers(&mut found, path_var);
    }

    #[cfg(target_os = "linux")]
    {
        discover_linux_browsers(&mut found, path_var);
        if found.is_empty() && is_wsl {
            discover_wsl_windows_browsers(&mut found);
        }
    }

    #[cfg(target_os = "macos")]
    {
        discover_macos_browsers(&mut found, path_var);
    }

    found
}

#[cfg(target_os = "windows")]
fn discover_windows_browsers(found: &mut Vec<ChromiumBrowser>, path_var: Option<&std::ffi::OsStr>) {
    let pf86 = std::env::var_os("ProgramFiles(x86)").map(PathBuf::from);
    let pf = std::env::var_os("ProgramFiles").map(PathBuf::from);
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);

    let candidates: &[(&str, &str)] = &[
        ("Microsoft Edge", "Microsoft\\Edge\\Application\\msedge.exe"),
        ("Google Chrome", "Google\\Chrome\\Application\\chrome.exe"),
        (
            "Brave",
            "BraveSoftware\\Brave-Browser\\Application\\brave.exe",
        ),
        ("Vivaldi", "Vivaldi\\Application\\vivaldi.exe"),
    ];

    for (name, rel) in candidates {
        for base in [pf86.as_ref(), pf.as_ref(), local.as_ref()]
            .into_iter()
            .flatten()
        {
            let full = base.join(rel);
            if full.is_file() {
                push_unique(
                    found,
                    ChromiumBrowser {
                        name: (*name).to_owned(),
                        executable: full,
                        is_windows_under_wsl: false,
                    },
                );
            }
        }
    }

    for (name, bin) in [
        ("Microsoft Edge", "msedge.exe"),
        ("Google Chrome", "chrome.exe"),
        ("Brave", "brave.exe"),
        ("Vivaldi", "vivaldi.exe"),
        ("Chromium", "chromium.exe"),
    ] {
        if let Some(exe) = find_in_path(bin, path_var) {
            push_unique(
                found,
                ChromiumBrowser {
                    name: name.to_owned(),
                    executable: exe,
                    is_windows_under_wsl: false,
                },
            );
        }
    }
}

#[cfg(target_os = "linux")]
fn discover_linux_browsers(found: &mut Vec<ChromiumBrowser>, path_var: Option<&std::ffi::OsStr>) {
    for (name, bin) in [
        ("Google Chrome", "google-chrome"),
        ("Google Chrome", "google-chrome-stable"),
        ("Chromium", "chromium"),
        ("Chromium", "chromium-browser"),
        ("Brave", "brave-browser"),
        ("Microsoft Edge", "microsoft-edge"),
        ("Microsoft Edge", "microsoft-edge-stable"),
        ("Vivaldi", "vivaldi"),
    ] {
        if let Some(exe) = find_in_path(bin, path_var) {
            push_unique(
                found,
                ChromiumBrowser {
                    name: name.to_owned(),
                    executable: exe,
                    is_windows_under_wsl: false,
                },
            );
        }
    }
}

#[cfg(target_os = "linux")]
fn discover_wsl_windows_browsers(found: &mut Vec<ChromiumBrowser>) {
    let fixed_candidates: &[(&str, &str)] = &[
        (
            "Microsoft Edge",
            "/mnt/c/Program Files (x86)/Microsoft/Edge/Application/msedge.exe",
        ),
        (
            "Microsoft Edge",
            "/mnt/c/Program Files/Microsoft/Edge/Application/msedge.exe",
        ),
        (
            "Google Chrome",
            "/mnt/c/Program Files/Google/Chrome/Application/chrome.exe",
        ),
        (
            "Google Chrome",
            "/mnt/c/Program Files (x86)/Google/Chrome/Application/chrome.exe",
        ),
        (
            "Brave",
            "/mnt/c/Program Files/BraveSoftware/Brave-Browser/Application/brave.exe",
        ),
        (
            "Vivaldi",
            "/mnt/c/Program Files/Vivaldi/Application/vivaldi.exe",
        ),
    ];

    for (name, path) in fixed_candidates {
        let p = PathBuf::from(path);
        if p.is_file() {
            push_unique(
                found,
                ChromiumBrowser {
                    name: (*name).to_owned(),
                    executable: p,
                    is_windows_under_wsl: true,
                },
            );
        }
    }

    if let Some(local_app_data) = resolve_wsl_windows_env_dir("LOCALAPPDATA") {
        let per_user_candidates: &[(&str, &str)] = &[
            ("Microsoft Edge", "Microsoft/Edge/Application/msedge.exe"),
            ("Google Chrome", "Google/Chrome/Application/chrome.exe"),
            (
                "Brave",
                "BraveSoftware/Brave-Browser/Application/brave.exe",
            ),
            ("Vivaldi", "Vivaldi/Application/vivaldi.exe"),
        ];
        for (name, rel) in per_user_candidates {
            let p = local_app_data.join(rel);
            if p.is_file() {
                push_unique(
                    found,
                    ChromiumBrowser {
                        name: (*name).to_owned(),
                        executable: p,
                        is_windows_under_wsl: true,
                    },
                );
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn discover_macos_browsers(found: &mut Vec<ChromiumBrowser>, path_var: Option<&std::ffi::OsStr>) {
    let app_candidates: &[(&str, &str)] = &[
        (
            "Google Chrome",
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        ),
        (
            "Microsoft Edge",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        ),
        (
            "Brave",
            "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        ),
        (
            "Chromium",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
        ),
        (
            "Vivaldi",
            "/Applications/Vivaldi.app/Contents/MacOS/Vivaldi",
        ),
    ];

    for (name, path) in app_candidates {
        let p = PathBuf::from(path);
        if p.is_file() {
            push_unique(
                found,
                ChromiumBrowser {
                    name: (*name).to_owned(),
                    executable: p,
                    is_windows_under_wsl: false,
                },
            );
        }
    }

    for (name, bin) in [
        ("Google Chrome", "google-chrome"),
        ("Chromium", "chromium"),
        ("Microsoft Edge", "microsoft-edge"),
    ] {
        if let Some(exe) = find_in_path(bin, path_var) {
            push_unique(
                found,
                ChromiumBrowser {
                    name: name.to_owned(),
                    executable: exe,
                    is_windows_under_wsl: false,
                },
            );
        }
    }
}

fn push_unique(list: &mut Vec<ChromiumBrowser>, item: ChromiumBrowser) {
    if !list.iter().any(|existing| existing.executable == item.executable) {
        list.push(item);
    }
}

fn find_in_path(binary: &str, path_var: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let path_var = path_var?;
    for dir in std::env::split_paths(path_var) {
        let full = dir.join(binary);
        if full.is_file() {
            return Some(full);
        }
        #[cfg(target_os = "windows")]
        if !binary.to_ascii_lowercase().ends_with(".exe") {
            let with_exe = dir.join(format!("{binary}.exe"));
            if with_exe.is_file() {
                return Some(with_exe);
            }
        }
    }
    None
}

fn detect_wsl() -> bool {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/version").is_ok_and(|content| {
            let lower = content.to_ascii_lowercase();
            lower.contains("microsoft") || lower.contains("wsl")
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

#[cfg(target_os = "linux")]
fn resolve_wsl_windows_env_dir(var_name: &str) -> Option<PathBuf> {
    let output = std::process::Command::new("cmd.exe")
        .args(["/C", &format!("echo %{var_name}%")])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let win_path = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if win_path.is_empty() || win_path.contains('%') {
        return None;
    }
    let wsl_out = std::process::Command::new("wslpath")
        .arg("-u")
        .arg(&win_path)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !wsl_out.status.success() {
        return None;
    }
    let linux_path = PathBuf::from(String::from_utf8_lossy(&wsl_out.stdout).trim());
    linux_path.is_dir().then_some(linux_path)
}

fn is_wsl_windows_mount_path(path: &Path) -> bool {
    let s = path.to_string_lossy();
    s.starts_with("/mnt/") && s.to_ascii_lowercase().ends_with(".exe")
}

fn infer_browser_name(executable: &Path) -> String {
    let stem = executable
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Browser")
        .to_ascii_lowercase();
    if stem.contains("edge") {
        "Microsoft Edge".to_owned()
    } else if stem.contains("brave") {
        "Brave".to_owned()
    } else if stem.contains("vivaldi") {
        "Vivaldi".to_owned()
    } else if stem.contains("chromium") {
        "Chromium".to_owned()
    } else if stem.contains("chrome") {
        "Google Chrome".to_owned()
    } else {
        "Browser".to_owned()
    }
}

/// Parses `<user-data-dir>/DevToolsActivePort` into `(port, websocket_path)`.
pub fn parse_devtools_active_port(content: &str) -> Result<(u16, String), BrowserAuthError> {
    let mut lines = content
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let Some(port_line) = lines.next() else {
        return Err(BrowserAuthError::Protocol(
            "DevToolsActivePort is empty".to_owned(),
        ));
    };
    let Some(path_line) = lines.next() else {
        return Err(BrowserAuthError::Protocol(
            "DevToolsActivePort is missing WebSocket path".to_owned(),
        ));
    };
    let port: u16 = port_line.parse().map_err(|_| {
        BrowserAuthError::Protocol("DevToolsActivePort contains an invalid port number".to_owned())
    })?;
    if port == 0 {
        return Err(BrowserAuthError::Protocol(
            "DevToolsActivePort port must be non-zero".to_owned(),
        ));
    }
    if !path_line.starts_with('/') {
        return Err(BrowserAuthError::Protocol(
            "DevToolsActivePort WebSocket path must start with '/'".to_owned(),
        ));
    }
    Ok((port, path_line.to_owned()))
}

/// Filters, deduplicates, and formats CDP cookies into an HTTP `Cookie` header.
///
/// Returns `Some(header)` only once both `SAPISID` (or `__Secure-3PAPISID`) and
/// `SID` are present on a YouTube domain. Priority order on duplicate names is
/// `music.youtube.com` > `.youtube.com` > other YouTube subdomains > `.google.com`.
/// Cookies restricted to non-root paths (such as `/accounts`) are excluded.
#[must_use]
pub fn assemble_cdp_cookie_header(cookies: &[CdpCookie], now_unix_secs: f64) -> Option<String> {
    let mut has_yt_sapisid = false;
    let mut has_yt_sid = false;
    let mut selected: BTreeMap<&str, (u8, &str)> = BTreeMap::new();

    for cookie in cookies {
        if !is_allowed_cookie_domain(&cookie.domain) {
            continue;
        }
        let path = cookie.path.trim();
        if !path.is_empty() && path != "/" {
            continue;
        }
        if let Some(expires) = cookie.expires
            && (expires.is_nan() || (expires > 0.0 && expires < now_unix_secs))
        {
            continue;
        }
        let name = cookie.name.trim();
        let value = cookie.value.trim();
        if name.is_empty()
            || value.is_empty()
            || name.contains(['=', ';', '\r', '\n'])
            || value.contains([';', '\r', '\n'])
        {
            continue;
        }

        if is_youtube_domain(&cookie.domain) {
            if name == "SAPISID" || name == "__Secure-3PAPISID" {
                has_yt_sapisid = true;
            }
            if name == "SID" {
                has_yt_sid = true;
            }
        }

        let prio = cookie_domain_priority(&cookie.domain);
        match selected.get(name) {
            Some((existing_prio, _)) if *existing_prio >= prio => {}
            _ => {
                selected.insert(name, (prio, value));
            }
        }
    }

    if !has_yt_sapisid || !has_yt_sid {
        return None;
    }

    let pairs: Vec<String> = selected
        .into_iter()
        .map(|(name, (_, value))| format!("{name}={value}"))
        .collect();
    Some(pairs.join("; "))
}

/// Resolves only when `*cancel_rx.borrow()` becomes `true` or the sender is dropped.
///
/// Using this helper inside `tokio::select!` ensures spurious `false` updates never
/// cancel an in-flight WebSocket frame read or write.
async fn wait_for_cancel(cancel_rx: &mut watch::Receiver<bool>) {
    loop {
        if *cancel_rx.borrow() {
            return;
        }
        if cancel_rx.changed().await.is_err() {
            return;
        }
    }
}

/// RAII guard that guarantees the spawned Chromium process is terminated before
/// its temporary profile directory is removed.
struct BrowserSessionGuard {
    child: Option<Child>,
    temp_dir: Option<TempDir>,
}

impl BrowserSessionGuard {
    fn new(child: Child, temp_dir: TempDir) -> Self {
        Self {
            child: Some(child),
            temp_dir: Some(temp_dir),
        }
    }

    fn has_exited(&mut self) -> bool {
        match self.child.as_mut() {
            Some(child) => matches!(child.try_wait(), Ok(Some(_))),
            None => true,
        }
    }

    /// Waits briefly for the child process to exit (used to classify a socket
    /// disconnect race as `WindowClosed` rather than an I/O error).
    async fn wait_for_exit_within(&mut self, grace: Duration) -> bool {
        let Some(child) = self.child.as_mut() else {
            return true;
        };
        if matches!(child.try_wait(), Ok(Some(_))) {
            return true;
        }
        matches!(tokio::time::timeout(grace, child.wait()).await, Ok(Ok(_)))
    }

    /// Transfers ownership of the profile `TempDir` after the child process has
    /// already exited (used to hand the profile directory into Phase 2).
    fn take_temp_dir_after_exit(mut self) -> Option<TempDir> {
        self.child = None;
        self.temp_dir.take()
    }

    async fn shutdown(mut self, ws: Option<&mut CdpWebSocket>) {
        if let Some(ws) = ws {
            let _ = tokio::time::timeout(
                Duration::from_millis(500),
                ws.send_browser_close(),
            )
            .await;
            let _ = ws.send_close().await;
        }

        if let Some(mut child) = self.child.take() {
            let exited_gracefully =
                tokio::time::timeout(GRACEFUL_CLOSE_TIMEOUT, child.wait()).await;
            if exited_gracefully.is_err() {
                debug!("browser did not exit gracefully after Browser.close; killing process");
                let _ = child.kill().await;
                let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;
            }
        }
        drop(self.temp_dir.take());
    }
}

impl Drop for BrowserSessionGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.start_kill();
            for _ in 0..5 {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(30));
            }
        }
        if let Some(dir) = self.temp_dir.take() {
            let path = dir.path().to_path_buf();
            if dir.close().is_err() {
                std::thread::sleep(Duration::from_millis(50));
                let _ = std::fs::remove_dir_all(&path);
            }
        }
    }
}

/// Inspects a snapshot copy of Chromium's `Default/History` SQLite database to
/// detect when Google Sign-In has redirected into `https://music.youtube.com/`.
///
/// Copies the database (plus optional `-wal`/`-shm` sidecars) into a short-lived
/// temporary directory so Chromium's live profile files are never locked or
/// mutated. Returns `false` if the file does not exist yet or cannot be read.
fn detect_phase1_ytm_navigation(profile_dir: &Path) -> bool {
    let default_dir = profile_dir.join("Default");
    let history_src = default_dir.join("History");
    if !history_src.is_file() {
        return false;
    }

    let Ok(probe_dir) = tempfile::Builder::new()
        .prefix("pear-history-probe-")
        .tempdir()
    else {
        return false;
    };

    let history_dst = probe_dir.path().join("History");
    if std::fs::copy(&history_src, &history_dst).is_err() {
        return false;
    }

    for suffix in ["-wal", "-shm"] {
        let sidecar_src = default_dir.join(format!("History{suffix}"));
        if sidecar_src.is_file() {
            let sidecar_dst = probe_dir.path().join(format!("History{suffix}"));
            let _ = std::fs::copy(&sidecar_src, &sidecar_dst);
        }
    }

    let Ok(conn) = Connection::open_with_flags(&history_dst, OpenFlags::SQLITE_OPEN_READ_WRITE)
    else {
        return false;
    };
    if conn.execute_batch("PRAGMA query_only = ON;").is_err() {
        return false;
    }

    conn.query_row(
        "SELECT 1 FROM urls \
         WHERE (url LIKE 'https://music.youtube.com/%' OR url = 'https://music.youtube.com') \
           AND visit_count > 0 \
         LIMIT 1",
        [],
        |row| row.get::<_, i64>(0),
    )
    .is_ok()
}

/// Asks the Phase 1 browser window to close gracefully so Chromium flushes its
/// SQLite cookie store cleanly before Phase 2 headless CDP extraction.
#[cfg(target_os = "windows")]
async fn request_graceful_browser_close(pid: u32, _is_windows_under_wsl: bool) {
    let mut cmd = Command::new("taskkill");
    cmd.args(["/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
    let _ = tokio::time::timeout(Duration::from_secs(3), cmd.status()).await;
}

/// Asks the Phase 1 browser window to close gracefully so Chromium flushes its
/// SQLite cookie store cleanly before Phase 2 headless CDP extraction.
#[cfg(unix)]
async fn request_graceful_browser_close(pid: u32, is_windows_under_wsl: bool) {
    if is_windows_under_wsl {
        // Under WSL, `child.id()` is a Linux PID rather than the Windows PID,
        // so skip automatic closing and let the user close the window manually.
        return;
    }
    let mut cmd = Command::new("kill");
    cmd.args(["-TERM", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let _ = tokio::time::timeout(Duration::from_secs(3), cmd.status()).await;
}

/// Builds CLI arguments for Phase 1: a clean interactive Chromium window with
/// no remote-debugging or automation flags so Google Sign-In accepts it normally.
#[must_use]
fn build_phase1_sign_in_args(user_data_arg: &str) -> Vec<String> {
    vec![
        format!("--user-data-dir={user_data_arg}"),
        "--no-first-run".to_owned(),
        "--no-default-browser-check".to_owned(),
        "--disable-background-mode".to_owned(),
        "--new-window".to_owned(),
        YTM_SIGN_IN_URL.to_owned(),
    ]
}

/// Builds CLI arguments for Phase 2: a short-lived headless Chromium process on
/// the same profile directory that decrypts its own cookies via CDP.
#[must_use]
fn build_phase2_headless_cdp_args(user_data_arg: &str) -> Vec<String> {
    vec![
        "--headless=new".to_owned(),
        format!("--user-data-dir={user_data_arg}"),
        "--remote-debugging-port=0".to_owned(),
        "--no-first-run".to_owned(),
        "--no-default-browser-check".to_owned(),
        "--disable-background-mode".to_owned(),
        "--disable-gpu".to_owned(),
        "about:blank".to_owned(),
    ]
}

/// Launches an isolated two-phase Chromium sign-in flow:
///
/// 1. Opens a clean interactive browser window (without `--remote-debugging-port`)
///    so Google's sign-in page does not reject the browser as insecure.
/// 2. Once the user signs in and closes the window, briefly launches the same
///    browser in `--headless=new` mode on the same temporary profile to read
///    the decrypted `HttpOnly` cookies via CDP, then cleans up the profile.
pub async fn sign_in_with_browser(
    browser: &ChromiumBrowser,
    cancel_rx: watch::Receiver<bool>,
) -> Result<BrowserAuthOutcome, BrowserAuthError> {
    sign_in_with_browser_config(
        browser,
        cancel_rx,
        DEFAULT_SIGN_IN_TIMEOUT,
        HEADLESS_POLL_INTERVAL,
    )
    .await
}

/// Configurable version of [`sign_in_with_browser`] with explicit timeout and poll interval.
pub async fn sign_in_with_browser_config(
    browser: &ChromiumBrowser,
    mut cancel_rx: watch::Receiver<bool>,
    timeout: Duration,
    poll_interval: Duration,
) -> Result<BrowserAuthOutcome, BrowserAuthError> {
    if *cancel_rx.borrow() {
        return Err(BrowserAuthError::Cancelled);
    }

    let (temp_dir, user_data_arg) = create_profile_temp_dir(browser).await?;

    // Phase 1: clean interactive sign-in without remote debugging flags.
    let mut interactive_cmd = Command::new(&browser.executable);
    interactive_cmd
        .args(build_phase1_sign_in_args(&user_data_arg))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(target_os = "windows")]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        interactive_cmd.creation_flags(CREATE_NO_WINDOW);
    }

    info!(
        browser = %browser.name,
        "launching clean browser window for YouTube Music sign-in (phase 1)"
    );
    let profile_dir_for_probe = temp_dir.path().to_path_buf();
    let interactive_child = interactive_cmd
        .spawn()
        .map_err(|err| BrowserAuthError::LaunchFailed(err.to_string()))?;
    let phase1_pid = interactive_child.id();
    let mut phase1_guard = BrowserSessionGuard::new(interactive_child, temp_dir);

    let deadline = tokio::time::Instant::now() + timeout;
    let mut poll_tick = tokio::time::interval(PHASE1_HISTORY_POLL_INTERVAL);
    poll_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut auto_close_requested = false;
    let mut post_login_close_at: Option<tokio::time::Instant> = None;

    let phase1_res: Result<(), BrowserAuthError> = loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            break Err(BrowserAuthError::Timeout);
        }

        if !auto_close_requested
            && let Some(close_at) = post_login_close_at
            && now >= close_at
        {
            auto_close_requested = true;
            if let Some(pid) = phase1_pid {
                info!(
                    browser = %browser.name,
                    "detected YouTube Music redirect after sign-in; closing browser window"
                );
                request_graceful_browser_close(pid, browser.is_windows_under_wsl).await;
            }
        }

        let Some(child) = phase1_guard.child.as_mut() else {
            break Ok(());
        };

        let next_timer = match post_login_close_at {
            Some(close_at) if !auto_close_requested => close_at.min(deadline),
            _ => deadline,
        };

        tokio::select! {
            wait_res = child.wait() => {
                break wait_res
                    .map(|_| ())
                    .map_err(|err| BrowserAuthError::Io(err.to_string()));
            }
            () = wait_for_cancel(&mut cancel_rx) => {
                break Err(BrowserAuthError::Cancelled);
            }
            () = tokio::time::sleep_until(next_timer) => {}
            _ = poll_tick.tick(), if !auto_close_requested && post_login_close_at.is_none() => {
                let probe_dir = profile_dir_for_probe.clone();
                let detected = tokio::task::spawn_blocking(move || {
                    detect_phase1_ytm_navigation(&probe_dir)
                })
                .await
                .unwrap_or(false);
                if detected {
                    debug!(
                        browser = %browser.name,
                        "observed YouTube Music navigation in temporary profile history; waiting for cookies to settle"
                    );
                    post_login_close_at = Some(tokio::time::Instant::now() + PHASE1_POST_LOGIN_SETTLE);
                }
            }
        }
    };

    if let Err(err) = phase1_res {
        phase1_guard.shutdown(None).await;
        return Err(err);
    }

    let Some(temp_dir) = phase1_guard.take_temp_dir_after_exit() else {
        return Err(BrowserAuthError::Io(
            "temporary browser profile was unexpectedly released".to_owned(),
        ));
    };

    // Give Chromium a brief moment to flush its cookie journal and release locks.
    tokio::select! {
        () = tokio::time::sleep(PHASE1_FLUSH_SETTLE) => {}
        () = wait_for_cancel(&mut cancel_rx) => {
            drop(temp_dir);
            return Err(BrowserAuthError::Cancelled);
        }
    }

    let port_file = temp_dir.path().join("DevToolsActivePort");
    let _ = std::fs::remove_file(&port_file);

    // Phase 2: brief headless CDP pass on the same profile to read decrypted cookies.
    let mut headless_cmd = Command::new(&browser.executable);
    headless_cmd
        .args(build_phase2_headless_cdp_args(&user_data_arg))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(target_os = "windows")]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        headless_cmd.creation_flags(CREATE_NO_WINDOW);
    }

    debug!(
        browser = %browser.name,
        "launching headless CDP pass to read persisted YouTube Music cookies (phase 2)"
    );
    let headless_child = match headless_cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            drop(temp_dir);
            return Err(BrowserAuthError::LaunchFailed(err.to_string()));
        }
    };
    let mut guard = BrowserSessionGuard::new(headless_child, temp_dir);

    let (port, ws_path) = match wait_for_devtools_port(&port_file, &mut guard, &mut cancel_rx).await
    {
        Ok(pair) => pair,
        Err(err) => {
            guard.shutdown(None).await;
            return Err(err);
        }
    };

    debug!(port, "connecting to headless browser CDP WebSocket endpoint");
    let connect_limit = WS_CONNECT_TIMEOUT.min(timeout);
    let connect_res = tokio::select! {
        res = tokio::time::timeout(connect_limit, CdpWebSocket::connect("127.0.0.1", port, &ws_path)) => {
            match res {
                Ok(Ok(ws)) => Ok(ws),
                Ok(Err(BrowserAuthError::Io(msg))) => {
                    if guard.wait_for_exit_within(DISCONNECT_EXIT_GRACE).await {
                        Err(BrowserAuthError::WindowClosed)
                    } else {
                        Err(BrowserAuthError::Io(msg))
                    }
                }
                Ok(Err(err)) => Err(err),
                Err(_) => Err(BrowserAuthError::Timeout),
            }
        }
        () = wait_for_cancel(&mut cancel_rx) => Err(BrowserAuthError::Cancelled),
    };

    let mut ws = match connect_res {
        Ok(ws) => ws,
        Err(err) => {
            guard.shutdown(None).await;
            return Err(err);
        }
    };

    let extract_timeout = HEADLESS_EXTRACT_TIMEOUT.min(timeout);
    let poll_result = poll_cdp_for_cookies_with_guard(
        &mut ws,
        Some(&mut guard),
        &mut cancel_rx,
        extract_timeout,
        poll_interval,
        Duration::ZERO,
    )
    .await;

    guard.shutdown(Some(&mut ws)).await;

    // If Phase 2 times out without finding SAPISID+SID, the user closed the Phase 1
    // browser window before completing Google sign-in.
    let cookie_header = match poll_result {
        Ok(header) => header,
        Err(BrowserAuthError::Timeout) => return Err(BrowserAuthError::WindowClosed),
        Err(err) => return Err(err),
    };

    info!(browser = %browser.name, "captured YouTube Music session cookies via two-phase CDP");
    Ok(BrowserAuthOutcome {
        browser_name: browser.name.clone(),
        cookie_header,
    })
}

async fn create_profile_temp_dir(
    browser: &ChromiumBrowser,
) -> Result<(TempDir, String), BrowserAuthError> {
    let is_win_wsl = browser.is_windows_under_wsl;
    tokio::task::spawn_blocking(move || {
        let temp_dir = if is_win_wsl {
            create_wsl_windows_temp_dir()
        } else {
            tempfile::Builder::new()
                .prefix("pear-rs-auth-")
                .tempdir()
                .map_err(|err| BrowserAuthError::Io(err.to_string()))
        }?;

        let user_data_arg = if is_win_wsl {
            convert_wsl_path_to_windows(temp_dir.path())?
        } else {
            temp_dir.path().to_string_lossy().into_owned()
        };
        Ok((temp_dir, user_data_arg))
    })
    .await
    .map_err(|err| BrowserAuthError::Io(format!("temp dir task failed: {err}")))?
}

fn create_wsl_windows_temp_dir() -> Result<TempDir, BrowserAuthError> {
    #[cfg(target_os = "linux")]
    if let Some(user_temp) = resolve_wsl_windows_env_dir("TEMP")
        && let Ok(dir) = tempfile::Builder::new()
            .prefix("pear-rs-auth-")
            .tempdir_in(&user_temp)
    {
        return Ok(dir);
    }

    let win_temp = PathBuf::from("/mnt/c/Windows/Temp");
    if win_temp.is_dir()
        && let Ok(dir) = tempfile::Builder::new()
            .prefix("pear-rs-auth-")
            .tempdir_in(&win_temp)
    {
        return Ok(dir);
    }
    tempfile::Builder::new()
        .prefix("pear-rs-auth-")
        .tempdir()
        .map_err(|err| BrowserAuthError::Io(err.to_string()))
}

fn convert_wsl_path_to_windows(path: &Path) -> Result<String, BrowserAuthError> {
    let output = std::process::Command::new("wslpath")
        .arg("-w")
        .arg(path)
        .output()
        .map_err(|err| BrowserAuthError::Io(format!("failed to invoke wslpath: {err}")))?;
    if !output.status.success() {
        return Err(BrowserAuthError::Io(
            "wslpath failed to convert temporary profile path".to_owned(),
        ));
    }
    let converted = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if converted.is_empty() {
        return Err(BrowserAuthError::Io(
            "wslpath returned an empty path".to_owned(),
        ));
    }
    Ok(converted)
}

async fn wait_for_devtools_port(
    port_file: &Path,
    guard: &mut BrowserSessionGuard,
    cancel_rx: &mut watch::Receiver<bool>,
) -> Result<(u16, String), BrowserAuthError> {
    let deadline = tokio::time::Instant::now() + DEVTOOLS_PORT_WAIT_TIMEOUT;

    loop {
        if *cancel_rx.borrow() {
            return Err(BrowserAuthError::Cancelled);
        }
        if guard.has_exited() {
            return Err(BrowserAuthError::WindowClosed);
        }

        let path_owned = port_file.to_path_buf();
        if let Ok(Ok(content)) =
            tokio::task::spawn_blocking(move || std::fs::read_to_string(&path_owned)).await
            && let Ok(parsed) = parse_devtools_active_port(&content)
        {
            return Ok(parsed);
        }

        if tokio::time::Instant::now() >= deadline {
            return Err(BrowserAuthError::DevToolsPortTimeout);
        }

        tokio::select! {
            _ = tokio::time::sleep(DEVTOOLS_PORT_POLL_INTERVAL) => {}
            () = wait_for_cancel(cancel_rx) => {
                return Err(BrowserAuthError::Cancelled);
            }
        }
    }
}

async fn poll_cdp_for_cookies_with_guard(
    ws: &mut CdpWebSocket,
    mut guard: Option<&mut BrowserSessionGuard>,
    cancel_rx: &mut watch::Receiver<bool>,
    timeout: Duration,
    poll_interval: Duration,
    settle_delay: Duration,
) -> Result<String, BrowserAuthError> {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut next_id: u64 = 1;

    loop {
        if *cancel_rx.borrow() {
            return Err(BrowserAuthError::Cancelled);
        }
        if guard.as_mut().is_some_and(|g| g.has_exited()) {
            return Err(BrowserAuthError::WindowClosed);
        }

        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Err(BrowserAuthError::Timeout);
        }
        let remaining = deadline.saturating_duration_since(now);

        let rpc_id = next_id;
        next_id = next_id.saturating_add(1);

        let response = tokio::select! {
            res = tokio::time::timeout(remaining, ws.call_storage_get_cookies(rpc_id)) => {
                match res {
                    Ok(Ok(cookies)) => cookies,
                    Ok(Err(BrowserAuthError::WindowClosed)) => {
                        return Err(BrowserAuthError::WindowClosed);
                    }
                    Ok(Err(BrowserAuthError::Io(msg))) => {
                        if let Some(g) = guard.as_mut()
                            && g.wait_for_exit_within(DISCONNECT_EXIT_GRACE).await
                        {
                            return Err(BrowserAuthError::WindowClosed);
                        }
                        return Err(BrowserAuthError::Io(msg));
                    }
                    Ok(Err(err)) => return Err(err),
                    Err(_) => return Err(BrowserAuthError::Timeout),
                }
            }
            () = wait_for_cancel(cancel_rx) => {
                return Err(BrowserAuthError::Cancelled);
            }
        };

        let now_unix = Timestamp::now().as_second() as f64;
        if let Some(initial_header) = assemble_cdp_cookie_header(&response, now_unix) {
            if !settle_delay.is_zero() {
                let wait = settle_delay
                    .min(deadline.saturating_duration_since(tokio::time::Instant::now()));
                if !wait.is_zero() {
                    tokio::select! {
                        _ = tokio::time::sleep(wait) => {}
                        () = wait_for_cancel(cancel_rx) => {
                            return Err(BrowserAuthError::Cancelled);
                        }
                    }
                    let final_id = next_id;
                    let final_remaining =
                        deadline.saturating_duration_since(tokio::time::Instant::now());
                    if !final_remaining.is_zero()
                        && let Ok(Ok(fresh_cookies)) = tokio::time::timeout(
                            final_remaining.min(Duration::from_secs(2)),
                            ws.call_storage_get_cookies(final_id),
                        )
                        .await
                        && let Some(fresh_header) = assemble_cdp_cookie_header(
                            &fresh_cookies,
                            Timestamp::now().as_second() as f64,
                        )
                    {
                        return Ok(fresh_header);
                    }
                }
            }
            return Ok(initial_header);
        }

        let sleep_dur = poll_interval
            .min(deadline.saturating_duration_since(tokio::time::Instant::now()));
        if sleep_dur.is_zero() {
            return Err(BrowserAuthError::Timeout);
        }

        tokio::select! {
            _ = tokio::time::sleep(sleep_dur) => {}
            () = wait_for_cancel(cancel_rx) => {
                return Err(BrowserAuthError::Cancelled);
            }
        }
    }
}

/// Minimal pure-Rust RFC 6455 loopback WebSocket client for CDP JSON-RPC.
struct CdpWebSocket {
    stream: BufReader<TcpStream>,
    close_id: u64,
}

#[derive(Deserialize)]
struct CdpResponsePayload {
    result: Option<CdpCookiesResult>,
    error: Option<CdpRpcError>,
}

#[derive(Deserialize)]
struct CdpCookiesResult {
    #[serde(default)]
    cookies: Vec<CdpCookie>,
}

#[derive(Deserialize)]
struct CdpRpcError {
    #[serde(default)]
    message: String,
}

impl CdpWebSocket {
    async fn connect(host: &str, port: u16, path: &str) -> Result<Self, BrowserAuthError> {
        let tcp = TcpStream::connect((host, port))
            .await
            .map_err(|err| BrowserAuthError::Io(format!("CDP TCP connect failed: {err}")))?;
        let mut stream = BufReader::new(tcp);

        let key_bytes = *Uuid::new_v4().as_bytes();
        let ws_key = base64_encode(&key_bytes);

        let handshake = format!(
            "GET {path} HTTP/1.1\r\n\
             Host: {host}:{port}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {ws_key}\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        stream
            .get_mut()
            .write_all(handshake.as_bytes())
            .await
            .map_err(|err| BrowserAuthError::Io(format!("CDP handshake write failed: {err}")))?;

        let mut header_bytes = 0usize;
        let mut status_line = String::new();
        let n = stream
            .read_line(&mut status_line)
            .await
            .map_err(|err| BrowserAuthError::Io(format!("CDP handshake read failed: {err}")))?;
        if n == 0 {
            return Err(BrowserAuthError::WindowClosed);
        }
        header_bytes += n;
        if status_line.split_whitespace().nth(1) != Some("101") {
            return Err(BrowserAuthError::Protocol(
                "CDP WebSocket upgrade was not accepted with HTTP 101".to_owned(),
            ));
        }

        let mut accept_header: Option<String> = None;
        loop {
            let mut line = String::new();
            let read = stream
                .read_line(&mut line)
                .await
                .map_err(|err| BrowserAuthError::Io(format!("CDP header read failed: {err}")))?;
            if read == 0 {
                return Err(BrowserAuthError::Protocol(
                    "unexpected EOF during CDP WebSocket handshake".to_owned(),
                ));
            }
            header_bytes += read;
            if header_bytes > MAX_HTTP_HEADER_BYTES {
                return Err(BrowserAuthError::Protocol(
                    "CDP WebSocket handshake headers exceeded size limit".to_owned(),
                ));
            }
            if line == "\r\n" || line == "\n" {
                break;
            }
            if let Some((name, val)) = line.split_once(':')
                && name.trim().eq_ignore_ascii_case("sec-websocket-accept")
            {
                accept_header = Some(val.trim().to_owned());
            }
        }

        let expected_accept = compute_ws_accept(&ws_key);
        if accept_header.as_deref() != Some(expected_accept.as_str()) {
            return Err(BrowserAuthError::Protocol(
                "CDP WebSocket Sec-WebSocket-Accept mismatch".to_owned(),
            ));
        }

        Ok(Self {
            stream,
            close_id: 900_000,
        })
    }

    async fn call_storage_get_cookies(&mut self, id: u64) -> Result<Vec<CdpCookie>, BrowserAuthError> {
        let req = serde_json::json!({
            "id": id,
            "method": "Storage.getCookies",
            "params": {}
        });
        let payload = serde_json::to_string(&req)
            .map_err(|err| BrowserAuthError::Protocol(err.to_string()))?;
        self.send_frame(0x1, payload.as_bytes()).await?;

        loop {
            let Some(text) = self.recv_text().await? else {
                return Err(BrowserAuthError::WindowClosed);
            };
            let raw: serde_json::Value = serde_json::from_str(&text).map_err(|_| {
                BrowserAuthError::Protocol("CDP response frame is not valid JSON".to_owned())
            })?;
            if raw.get("id").and_then(serde_json::Value::as_u64) != Some(id) {
                continue;
            }
            let env: CdpResponsePayload = serde_json::from_value(raw).map_err(|_| {
                BrowserAuthError::Protocol(
                    "CDP Storage.getCookies response had an unexpected schema".to_owned(),
                )
            })?;
            if let Some(err) = env.error {
                return Err(BrowserAuthError::Protocol(format!(
                    "Storage.getCookies failed: {}",
                    err.message
                )));
            }
            return Ok(env.result.map(|r| r.cookies).unwrap_or_default());
        }
    }

    async fn send_browser_close(&mut self) -> Result<(), BrowserAuthError> {
        let id = self.close_id;
        self.close_id = self.close_id.saturating_add(1);
        let req = serde_json::json!({
            "id": id,
            "method": "Browser.close",
            "params": {}
        });
        let payload = serde_json::to_string(&req)
            .map_err(|err| BrowserAuthError::Protocol(err.to_string()))?;
        self.send_frame(0x1, payload.as_bytes()).await
    }

    async fn send_close(&mut self) -> Result<(), BrowserAuthError> {
        self.send_frame(0x8, &[]).await
    }

    async fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), BrowserAuthError> {
        let mask_bytes = Uuid::new_v4().into_bytes();
        let mask = [mask_bytes[0], mask_bytes[1], mask_bytes[2], mask_bytes[3]];

        let mut frame = Vec::with_capacity(14 + payload.len());
        frame.push(0x80 | (opcode & 0x0F));

        let len = payload.len();
        if len < 126 {
            frame.push(0x80 | (len as u8));
        } else if len <= usize::from(u16::MAX) {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }

        frame.extend_from_slice(&mask);
        for (idx, &byte) in payload.iter().enumerate() {
            frame.push(byte ^ mask[idx % 4]);
        }

        self.stream
            .get_mut()
            .write_all(&frame)
            .await
            .map_err(|err| BrowserAuthError::Io(format!("CDP WebSocket write failed: {err}")))
    }

    async fn recv_text(&mut self) -> Result<Option<String>, BrowserAuthError> {
        let mut message = Vec::new();
        let mut expecting_continuation = false;

        loop {
            let mut header = [0u8; 2];
            if let Err(err) = self.stream.read_exact(&mut header).await {
                if err.kind() == std::io::ErrorKind::UnexpectedEof {
                    return Ok(None);
                }
                return Err(BrowserAuthError::Io(format!(
                    "CDP WebSocket read failed: {err}"
                )));
            }

            let fin = (header[0] & 0x80) != 0;
            let opcode = header[0] & 0x0F;
            let masked = (header[1] & 0x80) != 0;
            let len_code = header[1] & 0x7F;

            let payload_len: usize = match len_code {
                0..=125 => usize::from(len_code),
                126 => {
                    let mut ext = [0u8; 2];
                    self.stream.read_exact(&mut ext).await.map_err(|err| {
                        BrowserAuthError::Io(format!("CDP frame length read failed: {err}"))
                    })?;
                    usize::from(u16::from_be_bytes(ext))
                }
                127 => {
                    let mut ext = [0u8; 8];
                    self.stream.read_exact(&mut ext).await.map_err(|err| {
                        BrowserAuthError::Io(format!("CDP frame length read failed: {err}"))
                    })?;
                    let raw = u64::from_be_bytes(ext);
                    usize::try_from(raw).map_err(|_| {
                        BrowserAuthError::Protocol("CDP frame length overflow".to_owned())
                    })?
                }
                _ => unreachable!(),
            };

            if payload_len > MAX_WS_FRAME_BYTES
                || message.len().saturating_add(payload_len) > MAX_WS_FRAME_BYTES
            {
                return Err(BrowserAuthError::Protocol(
                    "CDP WebSocket frame exceeded size limit".to_owned(),
                ));
            }

            let mask_key = if masked {
                let mut key = [0u8; 4];
                self.stream.read_exact(&mut key).await.map_err(|err| {
                    BrowserAuthError::Io(format!("CDP frame mask read failed: {err}"))
                })?;
                Some(key)
            } else {
                None
            };

            let mut payload = vec![0u8; payload_len];
            if payload_len > 0 {
                self.stream.read_exact(&mut payload).await.map_err(|err| {
                    BrowserAuthError::Io(format!("CDP frame payload read failed: {err}"))
                })?;
                if let Some(key) = mask_key {
                    for (idx, byte) in payload.iter_mut().enumerate() {
                        *byte ^= key[idx % 4];
                    }
                }
            }

            match opcode {
                0x8 => {
                    // Close frame.
                    let _ = self.send_close().await;
                    return Ok(None);
                }
                0x9 => {
                    // Ping frame: reply with Pong carrying the same payload.
                    let _ = self.send_frame(0xA, &payload).await;
                }
                0xA => {
                    // Unsolicited Pong: ignore.
                }
                0x1 => {
                    message.clear();
                    message.extend_from_slice(&payload);
                    if fin {
                        let text = String::from_utf8(message).map_err(|_| {
                            BrowserAuthError::Protocol("CDP text frame is not valid UTF-8".to_owned())
                        })?;
                        return Ok(Some(text));
                    }
                    expecting_continuation = true;
                }
                0x0 if expecting_continuation => {
                    message.extend_from_slice(&payload);
                    if fin {
                        let text = String::from_utf8(message).map_err(|_| {
                            BrowserAuthError::Protocol("CDP text frame is not valid UTF-8".to_owned())
                        })?;
                        return Ok(Some(text));
                    }
                }
                _ => {
                    // Ignore binary or unexpected frames.
                }
            }
        }
    }
}

fn compute_ws_accept(ws_key: &str) -> String {
    let mut input = Vec::with_capacity(ws_key.len() + WS_GUID.len());
    input.extend_from_slice(ws_key.as_bytes());
    input.extend_from_slice(WS_GUID.as_bytes());
    let digest = sha1_digest(&input);
    base64_encode(&digest)
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map(u32::from).unwrap_or(0);
        let b2 = chunk.get(2).copied().map(u32::from).unwrap_or(0);
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(char::from(TABLE[((triple >> 18) & 0x3F) as usize]));
        out.push(char::from(TABLE[((triple >> 12) & 0x3F) as usize]));
        if chunk.len() > 1 {
            out.push(char::from(TABLE[((triple >> 6) & 0x3F) as usize]));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(char::from(TABLE[(triple & 0x3F) as usize]));
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use tokio::net::TcpListener;

    use super::*;

    #[test]
    fn parse_devtools_active_port_handles_valid_and_invalid_inputs() {
        let parsed = parse_devtools_active_port("9222\n/devtools/browser/abc-123\n");
        assert_eq!(
            parsed.ok(),
            Some((9222, "/devtools/browser/abc-123".to_owned()))
        );

        let crlf = parse_devtools_active_port("54321\r\n/devtools/browser/xyz\r\n");
        assert_eq!(
            crlf.ok(),
            Some((54321, "/devtools/browser/xyz".to_owned()))
        );

        assert!(parse_devtools_active_port("").is_err());
        assert!(parse_devtools_active_port("9222\n").is_err());
        assert!(parse_devtools_active_port("0\n/devtools/browser/x\n").is_err());
        assert!(parse_devtools_active_port("notaport\n/devtools/browser/x\n").is_err());
        assert!(parse_devtools_active_port("9222\ndevtools/browser/x\n").is_err());
    }

    #[test]
    fn assemble_cdp_cookies_filters_domains_expiry_paths_and_applies_priority() {
        let now = 1_700_000_000.0;
        let cookies = vec![
            CdpCookie {
                name: "SAPISID".to_owned(),
                value: "google_val".to_owned(),
                domain: ".google.com".to_owned(),
                path: "/".to_owned(),
                expires: Some(now + 3600.0),
            },
            CdpCookie {
                name: "SAPISID".to_owned(),
                value: "yt_val".to_owned(),
                domain: ".youtube.com".to_owned(),
                path: "/".to_owned(),
                expires: Some(now + 3600.0),
            },
            CdpCookie {
                name: "SAPISID".to_owned(),
                value: "music_val".to_owned(),
                domain: "music.youtube.com".to_owned(),
                path: "/".to_owned(),
                expires: Some(-1.0),
            },
            CdpCookie {
                name: "SID".to_owned(),
                value: "sid_val".to_owned(),
                domain: ".youtube.com".to_owned(),
                path: String::new(),
                expires: None,
            },
            CdpCookie {
                name: "SCOPED".to_owned(),
                value: "non_root".to_owned(),
                domain: ".youtube.com".to_owned(),
                path: "/accounts".to_owned(),
                expires: Some(now + 3600.0),
            },
            CdpCookie {
                name: "EXPIRED".to_owned(),
                value: "old".to_owned(),
                domain: ".youtube.com".to_owned(),
                path: "/".to_owned(),
                expires: Some(now - 10.0),
            },
            CdpCookie {
                name: "NAN_EXP".to_owned(),
                value: "bad".to_owned(),
                domain: ".youtube.com".to_owned(),
                path: "/".to_owned(),
                expires: Some(f64::NAN),
            },
            CdpCookie {
                name: "BAD;NAME".to_owned(),
                value: "val".to_owned(),
                domain: ".youtube.com".to_owned(),
                path: "/".to_owned(),
                expires: None,
            },
            CdpCookie {
                name: "BAD_VAL".to_owned(),
                value: "a\r\nb".to_owned(),
                domain: ".youtube.com".to_owned(),
                path: "/".to_owned(),
                expires: None,
            },
            CdpCookie {
                name: "EVIL".to_owned(),
                value: "bad".to_owned(),
                domain: "evil-youtube.com".to_owned(),
                path: "/".to_owned(),
                expires: Some(now + 3600.0),
            },
            CdpCookie {
                name: "OTHER".to_owned(),
                value: "nope".to_owned(),
                domain: "example.com".to_owned(),
                path: "/".to_owned(),
                expires: Some(now + 3600.0),
            },
            CdpCookie {
                name: "HSID".to_owned(),
                value: "hsid_google".to_owned(),
                domain: ".google.com".to_owned(),
                path: "/".to_owned(),
                expires: Some(now + 3600.0),
            },
        ];

        let header = assemble_cdp_cookie_header(&cookies, now);
        assert_eq!(
            header.as_deref(),
            Some("HSID=hsid_google; SAPISID=music_val; SID=sid_val")
        );
    }

    #[test]
    fn assemble_cdp_cookies_requires_both_sapisid_and_sid_on_youtube() {
        let now = 1_700_000_000.0;
        let only_sapisid = vec![CdpCookie {
            name: "SAPISID".to_owned(),
            value: "v1".to_owned(),
            domain: ".youtube.com".to_owned(),
            path: "/".to_owned(),
            expires: Some(-1.0),
        }];
        assert!(assemble_cdp_cookie_header(&only_sapisid, now).is_none());

        let only_google = vec![
            CdpCookie {
                name: "SAPISID".to_owned(),
                value: "v1".to_owned(),
                domain: ".google.com".to_owned(),
                path: "/".to_owned(),
                expires: Some(-1.0),
            },
            CdpCookie {
                name: "SID".to_owned(),
                value: "v2".to_owned(),
                domain: ".google.com".to_owned(),
                path: "/".to_owned(),
                expires: Some(-1.0),
            },
        ];
        assert!(assemble_cdp_cookie_header(&only_google, now).is_none());

        let secure_3p = vec![
            CdpCookie {
                name: "__Secure-3PAPISID".to_owned(),
                value: "v3p".to_owned(),
                domain: ".youtube.com".to_owned(),
                path: "/".to_owned(),
                expires: None,
            },
            CdpCookie {
                name: "SID".to_owned(),
                value: "sid".to_owned(),
                domain: ".youtube.com".to_owned(),
                path: "/".to_owned(),
                expires: None,
            },
        ];
        assert_eq!(
            assemble_cdp_cookie_header(&secure_3p, now).as_deref(),
            Some("SID=sid; __Secure-3PAPISID=v3p")
        );
    }

    #[test]
    fn discovery_helpers_honor_override_path_and_wsl_detection() {
        let Ok(tmp) = tempfile::tempdir() else {
            panic!("failed to create tempdir");
        };
        let fake_edge = tmp.path().join("microsoft-edge");
        assert!(std::fs::write(&fake_edge, b"").is_ok());

        let path_os = tmp.path().as_os_str();
        let override_str = fake_edge.to_string_lossy().into_owned();
        let found = discover_chromium_browsers_inner(Some(&override_str), Some(path_os), false);
        assert!(!found.is_empty());
        assert_eq!(found[0].name, "Microsoft Edge");
        assert_eq!(found[0].executable, fake_edge);
        // Deduplication ensures the same path is not listed twice.
        assert_eq!(
            found.iter().filter(|b| b.executable == fake_edge).count(),
            1
        );

        assert!(is_wsl_windows_mount_path(Path::new(
            "/mnt/c/Program Files (x86)/Microsoft/Edge/Application/msedge.exe"
        )));
        assert!(!is_wsl_windows_mount_path(Path::new("/usr/bin/chromium")));
        assert_eq!(
            infer_browser_name(Path::new("/opt/brave/brave-browser")),
            "Brave"
        );
        assert_eq!(
            infer_browser_name(Path::new("C:\\Program Files\\Vivaldi\\vivaldi.exe")),
            "Vivaldi"
        );
    }

    #[test]
    fn debug_redacts_cookie_values() {
        let outcome = BrowserAuthOutcome {
            browser_name: "Microsoft Edge".to_owned(),
            cookie_header: "SAPISID=supersecret; SID=anothersecret".to_owned(),
        };
        let dbg = format!("{outcome:?}");
        assert!(!dbg.contains("supersecret"));
        assert!(!dbg.contains("anothersecret"));
        assert!(dbg.contains("<redacted>"));

        let cookie = CdpCookie {
            name: "SAPISID".to_owned(),
            value: "topsecretvalue".to_owned(),
            domain: ".youtube.com".to_owned(),
            path: "/".to_owned(),
            expires: None,
        };
        let cdbg = format!("{cookie:?}");
        assert!(!cdbg.contains("topsecretvalue"));
        assert!(cdbg.contains("<redacted>"));
    }

    #[test]
    fn ws_accept_matches_rfc6455_example() {
        assert_eq!(
            compute_ws_accept("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    async fn read_ws_client_frame(reader: &mut BufReader<TcpStream>) -> Option<(u8, Vec<u8>)> {
        let mut header = [0u8; 2];
        reader.read_exact(&mut header).await.ok()?;
        let opcode = header[0] & 0x0F;
        let masked = (header[1] & 0x80) != 0;
        let len_code = header[1] & 0x7F;
        let len: usize = match len_code {
            0..=125 => usize::from(len_code),
            126 => {
                let mut ext = [0u8; 2];
                reader.read_exact(&mut ext).await.ok()?;
                usize::from(u16::from_be_bytes(ext))
            }
            127 => {
                let mut ext = [0u8; 8];
                reader.read_exact(&mut ext).await.ok()?;
                usize::try_from(u64::from_be_bytes(ext)).ok()?
            }
            _ => return None,
        };
        let mask = if masked {
            let mut m = [0u8; 4];
            reader.read_exact(&mut m).await.ok()?;
            Some(m)
        } else {
            None
        };
        let mut payload = vec![0u8; len];
        if len > 0 {
            reader.read_exact(&mut payload).await.ok()?;
            if let Some(m) = mask {
                for (i, b) in payload.iter_mut().enumerate() {
                    *b ^= m[i % 4];
                }
            }
        }
        Some((opcode, payload))
    }

    async fn write_ws_server_frame(stream: &mut TcpStream, fin: bool, opcode: u8, bytes: &[u8]) {
        let mut frame = Vec::with_capacity(10 + bytes.len());
        frame.push((if fin { 0x80 } else { 0x00 }) | (opcode & 0x0F));
        if bytes.len() < 126 {
            frame.push(bytes.len() as u8);
        } else if bytes.len() <= usize::from(u16::MAX) {
            frame.push(126);
            frame.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
        } else {
            frame.push(127);
            frame.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
        }
        frame.extend_from_slice(bytes);
        let _ = stream.write_all(&frame).await;
    }

    async fn write_ws_server_text(stream: &mut TcpStream, text: &str) {
        write_ws_server_frame(stream, true, 0x1, text.as_bytes()).await;
    }

    #[derive(Clone, Copy)]
    enum MockServerMode {
        CookiesOnPoll(usize),
        NeverCookies,
        CloseOnFirstPoll,
        FragmentedWithPing,
    }

    async fn spawn_mock_cdp_server(
        mode: MockServerMode,
    ) -> (u16, Arc<AtomicUsize>, Arc<AtomicBool>, Arc<AtomicBool>) {
        let Ok(listener) = TcpListener::bind("127.0.0.1:0").await else {
            panic!("failed to bind mock CDP listener");
        };
        let Ok(addr) = listener.local_addr() else {
            panic!("failed to get mock CDP local_addr");
        };
        let poll_count = Arc::new(AtomicUsize::new(0));
        let browser_closed = Arc::new(AtomicBool::new(false));
        let pong_received = Arc::new(AtomicBool::new(false));
        let poll_count_clone = Arc::clone(&poll_count);
        let browser_closed_clone = Arc::clone(&browser_closed);
        let pong_received_clone = Arc::clone(&pong_received);

        tokio::spawn(async move {
            let Ok((socket, _)) = listener.accept().await else {
                return;
            };
            let mut reader = BufReader::new(socket);
            let mut ws_key = String::new();
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line).await {
                    Ok(0) | Err(_) => return,
                    Ok(_) => {
                        if line == "\r\n" || line == "\n" {
                            break;
                        }
                        if let Some((name, val)) = line.split_once(':')
                            && name.trim().eq_ignore_ascii_case("sec-websocket-key")
                        {
                            ws_key = val.trim().to_owned();
                        }
                    }
                }
            }
            let accept = compute_ws_accept(&ws_key);
            let resp = format!(
                "HTTP/1.1 101 Switching Protocols\r\n\
                 Upgrade: websocket\r\n\
                 Connection: Upgrade\r\n\
                 Sec-WebSocket-Accept: {accept}\r\n\r\n"
            );
            if reader.get_mut().write_all(resp.as_bytes()).await.is_err() {
                return;
            }

            while let Some((opcode, payload)) = read_ws_client_frame(&mut reader).await {
                if opcode == 0x8 {
                    break;
                }
                if opcode == 0xA {
                    pong_received_clone.store(true, Ordering::SeqCst);
                    continue;
                }
                if opcode != 0x1 {
                    continue;
                }
                let Ok(val) = serde_json::from_slice::<serde_json::Value>(&payload) else {
                    continue;
                };
                let id = val.get("id").and_then(serde_json::Value::as_u64).unwrap_or(0);
                let method = val
                    .get("method")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");

                if method == "Browser.close" {
                    browser_closed_clone.store(true, Ordering::SeqCst);
                    let reply = serde_json::json!({ "id": id, "result": {} });
                    write_ws_server_text(reader.get_mut(), &reply.to_string()).await;
                    break;
                }

                if method == "Storage.getCookies" {
                    let count = poll_count_clone.fetch_add(1, Ordering::SeqCst) + 1;
                    match mode {
                        MockServerMode::CloseOnFirstPoll => {
                            write_ws_server_frame(reader.get_mut(), true, 0x8, &[]).await;
                            break;
                        }
                        MockServerMode::FragmentedWithPing => {
                            // Send a Ping before the fragmented response.
                            write_ws_server_frame(reader.get_mut(), true, 0x9, b"hi").await;
                            let reply = serde_json::json!({
                                "id": id,
                                "result": {
                                    "cookies": [
                                        {
                                            "name": "SAPISID",
                                            "value": "frag_sapisid",
                                            "domain": ".youtube.com",
                                            "path": "/",
                                            "expires": null
                                        },
                                        {
                                            "name": "SID",
                                            "value": "frag_sid",
                                            "domain": ".youtube.com",
                                            "path": "/",
                                            "expires": -1
                                        }
                                    ]
                                }
                            })
                            .to_string();
                            let mid = reply.len() / 2;
                            write_ws_server_frame(
                                reader.get_mut(),
                                false,
                                0x1,
                                &reply.as_bytes()[..mid],
                            )
                            .await;
                            write_ws_server_frame(
                                reader.get_mut(),
                                true,
                                0x0,
                                &reply.as_bytes()[mid..],
                            )
                            .await;
                        }
                        MockServerMode::CookiesOnPoll(target) => {
                            let event = serde_json::json!({
                                "method": "Target.targetInfoChanged",
                                "params": {}
                            });
                            write_ws_server_text(reader.get_mut(), &event.to_string()).await;

                            let cookies = if count >= target {
                                serde_json::json!([
                                    {
                                        "name": "SAPISID",
                                        "value": "mock_sapisid",
                                        "domain": ".youtube.com",
                                        "path": "/",
                                        "expires": -1
                                    },
                                    {
                                        "name": "SID",
                                        "value": "mock_sid",
                                        "domain": ".youtube.com",
                                        "path": "/",
                                        "expires": null
                                    },
                                    {
                                        "name": "IGNORE",
                                        "value": "bad",
                                        "domain": "evil-youtube.com",
                                        "path": "/",
                                        "expires": -1
                                    }
                                ])
                            } else {
                                serde_json::json!([])
                            };
                            let reply = serde_json::json!({
                                "id": id,
                                "result": { "cookies": cookies }
                            });
                            write_ws_server_text(reader.get_mut(), &reply.to_string()).await;
                        }
                        MockServerMode::NeverCookies => {
                            let reply = serde_json::json!({
                                "id": id,
                                "result": { "cookies": [] }
                            });
                            write_ws_server_text(reader.get_mut(), &reply.to_string()).await;
                        }
                    }
                }
            }
        });

        (addr.port(), poll_count, browser_closed, pong_received)
    }

    #[tokio::test]
    async fn cdp_poll_succeeds_on_second_attempt_and_closes_browser() {
        let (port, poll_count, browser_closed, _) =
            spawn_mock_cdp_server(MockServerMode::CookiesOnPoll(2)).await;
        let Ok(mut ws) = CdpWebSocket::connect("127.0.0.1", port, "/devtools/browser/test").await
        else {
            panic!("mock CDP connect failed");
        };
        let (_tx, mut cancel_rx) = watch::channel(false);

        let result = poll_cdp_for_cookies_with_guard(
            &mut ws,
            None,
            &mut cancel_rx,
            Duration::from_secs(5),
            Duration::from_millis(20),
            Duration::ZERO,
        )
        .await;

        assert_eq!(
            result.ok().as_deref(),
            Some("SAPISID=mock_sapisid; SID=mock_sid")
        );
        assert_eq!(poll_count.load(Ordering::SeqCst), 2);

        assert!(ws.send_browser_close().await.is_ok());
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(browser_closed.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn cdp_poll_handles_fragmented_frames_ping_pong_and_null_expires() {
        let (port, _poll_count, _browser_closed, pong_received) =
            spawn_mock_cdp_server(MockServerMode::FragmentedWithPing).await;
        let Ok(mut ws) = CdpWebSocket::connect("127.0.0.1", port, "/devtools/browser/test").await
        else {
            panic!("mock CDP connect failed");
        };
        let (_tx, mut cancel_rx) = watch::channel(false);

        let result = poll_cdp_for_cookies_with_guard(
            &mut ws,
            None,
            &mut cancel_rx,
            Duration::from_secs(5),
            Duration::from_millis(20),
            Duration::ZERO,
        )
        .await;

        assert_eq!(
            result.ok().as_deref(),
            Some("SAPISID=frag_sapisid; SID=frag_sid")
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(pong_received.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn cdp_poll_handles_window_closed_frame() {
        let (port, _, _, _) = spawn_mock_cdp_server(MockServerMode::CloseOnFirstPoll).await;
        let Ok(mut ws) = CdpWebSocket::connect("127.0.0.1", port, "/devtools/browser/test").await
        else {
            panic!("mock CDP connect failed");
        };
        let (_tx, mut cancel_rx) = watch::channel(false);

        let result = poll_cdp_for_cookies_with_guard(
            &mut ws,
            None,
            &mut cancel_rx,
            Duration::from_secs(5),
            Duration::from_millis(20),
            Duration::ZERO,
        )
        .await;

        assert!(matches!(result, Err(BrowserAuthError::WindowClosed)));
    }

    #[tokio::test]
    async fn cdp_poll_handles_cancellation() {
        let (port, _, _, _) = spawn_mock_cdp_server(MockServerMode::NeverCookies).await;
        let Ok(mut ws) = CdpWebSocket::connect("127.0.0.1", port, "/devtools/browser/test").await
        else {
            panic!("mock CDP connect failed");
        };
        let (tx, mut cancel_rx) = watch::channel(false);

        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            let _ = tx.send(true);
        });

        let result = poll_cdp_for_cookies_with_guard(
            &mut ws,
            None,
            &mut cancel_rx,
            Duration::from_secs(5),
            Duration::from_millis(20),
            Duration::ZERO,
        )
        .await;

        assert!(matches!(result, Err(BrowserAuthError::Cancelled)));
    }

    #[tokio::test]
    async fn cdp_poll_handles_timeout() {
        let (port, _, _, _) = spawn_mock_cdp_server(MockServerMode::NeverCookies).await;
        let Ok(mut ws) = CdpWebSocket::connect("127.0.0.1", port, "/devtools/browser/test").await
        else {
            panic!("mock CDP connect failed");
        };
        let (_tx, mut cancel_rx) = watch::channel(false);

        let result = poll_cdp_for_cookies_with_guard(
            &mut ws,
            None,
            &mut cancel_rx,
            Duration::from_millis(80),
            Duration::from_millis(20),
            Duration::ZERO,
        )
        .await;

        assert!(matches!(result, Err(BrowserAuthError::Timeout)));
    }

    #[test]
    fn phase1_args_omit_cdp_and_automation_flags_and_phase2_uses_headless_cdp() {
        let p1 = build_phase1_sign_in_args("/tmp/pear-profile");
        assert!(p1.iter().any(|a| a == "--user-data-dir=/tmp/pear-profile"));
        assert!(p1.iter().any(|a| a == "--disable-background-mode"));
        assert!(p1.iter().any(|a| a == YTM_SIGN_IN_URL));
        assert!(
            !p1.iter().any(|a| a.starts_with("--remote-debugging-port")
                || a == "--disable-extensions"
                || a == "--disable-default-apps"
                || a == "--enable-automation"
                || a.starts_with("--app=")),
            "Phase 1 args must not include remote debugging or automation flags: {p1:?}"
        );

        let p2 = build_phase2_headless_cdp_args("/tmp/pear-profile");
        assert!(p2.iter().any(|a| a == "--headless=new"));
        assert!(p2.iter().any(|a| a == "--user-data-dir=/tmp/pear-profile"));
        assert!(p2.iter().any(|a| a == "--remote-debugging-port=0"));
        assert!(p2.iter().any(|a| a == "about:blank"));
    }

    #[test]
    fn detect_phase1_ytm_navigation_requires_visited_music_url() {
        let Ok(profile_dir) = TempDir::new() else {
            panic!("failed to create temp profile dir");
        };
        assert!(!detect_phase1_ytm_navigation(profile_dir.path()));

        let default_dir = profile_dir.path().join("Default");
        assert!(std::fs::create_dir_all(&default_dir).is_ok());
        let history_path = default_dir.join("History");
        let Ok(conn) = Connection::open(&history_path) else {
            panic!("failed to create mock history db");
        };
        assert!(
            conn.execute_batch(
                "CREATE TABLE urls (id INTEGER PRIMARY KEY, url LONGVARCHAR, visit_count INTEGER);",
            )
            .is_ok()
        );
        assert!(
            conn.execute(
                "INSERT INTO urls (url, visit_count) VALUES (?1, ?2)",
                (YTM_SIGN_IN_URL, 1_i64),
            )
            .is_ok()
        );
        assert!(
            conn.execute(
                "INSERT INTO urls (url, visit_count) VALUES (?1, ?2)",
                ("https://music.youtube.com/", 0_i64),
            )
            .is_ok()
        );
        assert!(!detect_phase1_ytm_navigation(profile_dir.path()));

        assert!(
            conn.execute(
                "UPDATE urls SET visit_count = 1 WHERE url = 'https://music.youtube.com/'",
                [],
            )
            .is_ok()
        );
        assert!(detect_phase1_ytm_navigation(profile_dir.path()));
    }
}
