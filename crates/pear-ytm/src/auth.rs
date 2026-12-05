use std::fmt::Write as _;

use jiff::Timestamp;
use pear_storage::{SECRET_YTM_OAUTH_TOKEN, SecretVault};
use reqwest::Client;
use rustypipe::client::RustyPipe;
use serde::{Deserialize, Serialize};
use tracing::{debug, info};

use crate::error::{YtmError, YtmResult};

/// Походження YouTube Music для обчислення заголовка `SAPISIDHASH`.
pub const YTM_ORIGIN: &str = "https://music.youtube.com";

/// Стан авторизації користувача в YouTube Music.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthStatus {
    #[default]
    SignedOut,
    OAuth,
    Cookie,
    OAuthAndCookie,
}

impl AuthStatus {
    #[must_use]
    pub const fn is_signed_in(self) -> bool {
        !matches!(self, Self::SignedOut)
    }

    #[must_use]
    pub const fn has_cookie_auth(self) -> bool {
        matches!(self, Self::Cookie | Self::OAuthAndCookie)
    }

    #[must_use]
    pub const fn has_oauth(self) -> bool {
        matches!(self, Self::OAuth | Self::OAuthAndCookie)
    }
}

/// Перевірені cookie-облікові дані для авторизованих запитів `WEB_REMIX`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CookieCredentials {
    cookie_header: String,
    sapisid: String,
}

impl CookieCredentials {
    /// Валідує рядок `Cookie` і витягує `SAPISID` або `__Secure-3PAPISID`.
    pub fn parse(cookie_header: &str) -> YtmResult<Self> {
        let cleaned = cookie_header.trim().replace(['\r', '\n'], "");
        let Some(sapisid) = extract_sapisid(&cleaned) else {
            return Err(YtmError::InvalidQuery(
                "cookie не містить SAPISID або __Secure-3PAPISID".to_owned(),
            ));
        };
        Ok(Self {
            cookie_header: cleaned,
            sapisid,
        })
    }

    #[must_use]
    pub fn cookie_header(&self) -> &str {
        &self.cookie_header
    }

    #[must_use]
    pub fn sapisid(&self) -> &str {
        &self.sapisid
    }

    /// Генерує заголовок `Authorization: SAPISIDHASH <ts>_<sha1>` для поточного часу.
    #[must_use]
    pub fn authorization_header(&self, origin: &str) -> String {
        let secs = u64::try_from(Timestamp::now().as_second()).unwrap_or(0);
        compute_sapisidhash(&self.sapisid, origin, secs)
    }
}

/// Параметри Google OAuth 2.0 Device Flow (RFC 8628).
#[derive(Debug, Clone)]
pub struct OAuthDeviceFlowConfig {
    pub client_id: String,
    pub client_secret: String,
    pub scope: String,
    pub device_code_url: String,
    pub token_url: String,
}

impl OAuthDeviceFlowConfig {
    /// Створює конфігурацію для стандартних Google OAuth 2.0 Device Flow ендпоїнтів.
    #[must_use]
    pub fn google(client_id: impl Into<String>, client_secret: impl Into<String>) -> Self {
        Self {
            client_id: client_id.into(),
            client_secret: client_secret.into(),
            scope: "https://www.googleapis.com/auth/youtube".to_owned(),
            device_code_url: "https://oauth2.googleapis.com/device/code".to_owned(),
            token_url: "https://oauth2.googleapis.com/token".to_owned(),
        }
    }
}

/// Код підтвердження для відображення користувачу під час OAuth Device Flow.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceCodePrompt {
    pub device_code: String,
    pub user_code: String,
    pub verification_url: String,
    pub expires_in_secs: u64,
    pub interval_secs: u64,
}

/// Збережений OAuth-токен (живе виключно в системному keyring через `SecretVault`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthToken {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub token_type: String,
    pub expires_at_unix_secs: i64,
}

impl OAuthToken {
    #[must_use]
    pub fn is_expired(&self) -> bool {
        Timestamp::now().as_second() + 60 >= self.expires_at_unix_secs
    }
}

/// Результат одного кроку опитування OAuth Device Flow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DevicePollOutcome {
    Pending,
    SlowDown,
    Authorized(OAuthToken),
}

/// Менеджер авторизації YouTube Music поверх системного keyring (`pear_storage::SecretVault`).
#[derive(Clone)]
pub struct YtmAuthManager {
    vault: SecretVault,
    http: Client,
    oauth: Option<OAuthDeviceFlowConfig>,
}

impl YtmAuthManager {
    #[must_use]
    pub fn new(vault: SecretVault, http: Client) -> Self {
        Self {
            vault,
            http,
            oauth: None,
        }
    }

    #[must_use]
    pub fn with_oauth_config(mut self, config: OAuthDeviceFlowConfig) -> Self {
        self.oauth = Some(config);
        self
    }

    /// Поточний статус збереженої сесії у системному keyring.
    pub fn status(&self) -> YtmResult<AuthStatus> {
        let has_cookie = self.load_cookies()?.is_some();
        let has_oauth = self.load_oauth_token()?.is_some();
        Ok(match (has_oauth, has_cookie) {
            (true, true) => AuthStatus::OAuthAndCookie,
            (true, false) => AuthStatus::OAuth,
            (false, true) => AuthStatus::Cookie,
            (false, false) => AuthStatus::SignedOut,
        })
    }

    /// Зберігає HTTP-заголовок `Cookie` у системному keyring після валідації `SAPISID`.
    pub fn save_cookie_header(&self, raw_cookie: &str) -> YtmResult<CookieCredentials> {
        let creds = CookieCredentials::parse(raw_cookie)?;
        self.vault
            .set_ytm_cookies(creds.cookie_header())
            .map_err(|err| YtmError::Client(err.to_string()))?;
        info!("збережено cookies YouTube Music у системний keyring");
        Ok(creds)
    }

    /// Парсить Netscape `cookies.txt`, валідує `SAPISID` і зберігає в системному keyring.
    pub fn save_cookie_txt(&self, netscape_txt: &str) -> YtmResult<CookieCredentials> {
        let header = parse_netscape_cookies_txt(netscape_txt);
        self.save_cookie_header(&header)
    }

    /// Зчитує збережені cookie-облікові дані з системного keyring.
    pub fn load_cookies(&self) -> YtmResult<Option<CookieCredentials>> {
        let raw = self
            .vault
            .get_ytm_cookies()
            .map_err(|err| YtmError::Client(err.to_string()))?;
        match raw {
            Some(cookie) => Ok(Some(CookieCredentials::parse(&cookie)?)),
            None => Ok(None),
        }
    }

    /// Видаляє cookies із системного keyring.
    pub fn clear_cookies(&self) -> YtmResult<()> {
        self.vault
            .clear_ytm_cookies()
            .map_err(|err| YtmError::Client(err.to_string()))
    }

    /// Зчитує OAuth-токен із системного keyring.
    pub fn load_oauth_token(&self) -> YtmResult<Option<OAuthToken>> {
        self.vault
            .get_json::<OAuthToken>(SECRET_YTM_OAUTH_TOKEN)
            .map_err(|err| YtmError::Client(err.to_string()))
    }

    /// Зберігає OAuth-токен у системному keyring.
    pub fn save_oauth_token(&self, token: &OAuthToken) -> YtmResult<()> {
        self.vault
            .set_json(SECRET_YTM_OAUTH_TOKEN, token)
            .map_err(|err| YtmError::Client(err.to_string()))
    }

    /// Ініціює Google OAuth 2.0 Device Flow і повертає `user_code` та `verification_url`.
    pub async fn request_oauth_device_code(&self) -> YtmResult<DeviceCodePrompt> {
        let cfg = self
            .oauth
            .as_ref()
            .ok_or_else(|| YtmError::InvalidQuery("OAuth Device Flow не налаштовано".to_owned()))?;
        let resp = self
            .http
            .post(&cfg.device_code_url)
            .form(&[
                ("client_id", cfg.client_id.as_str()),
                ("scope", cfg.scope.as_str()),
            ])
            .send()
            .await
            .map_err(|err| YtmError::Client(err.to_string()))?;
        if !resp.status().is_success() {
            return Err(YtmError::Client(format!(
                "OAuth device/code повернув HTTP {}",
                resp.status()
            )));
        }
        let payload: RawDeviceCodeResponse = resp
            .json()
            .await
            .map_err(|err| YtmError::Client(err.to_string()))?;
        Ok(DeviceCodePrompt {
            device_code: payload.device_code,
            user_code: payload.user_code,
            verification_url: payload.verification_url,
            expires_in_secs: payload.expires_in,
            interval_secs: payload.interval.unwrap_or(5).max(1),
        })
    }

    /// Опитує OAuth token endpoint; після підтвердження автоматично зберігає токен у keyring.
    pub async fn poll_oauth_device_token(
        &self,
        prompt: &DeviceCodePrompt,
    ) -> YtmResult<DevicePollOutcome> {
        let cfg = self
            .oauth
            .as_ref()
            .ok_or_else(|| YtmError::InvalidQuery("OAuth Device Flow не налаштовано".to_owned()))?;
        let resp = self
            .http
            .post(&cfg.token_url)
            .form(&[
                ("client_id", cfg.client_id.as_str()),
                ("client_secret", cfg.client_secret.as_str()),
                ("device_code", prompt.device_code.as_str()),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ])
            .send()
            .await
            .map_err(|err| YtmError::Client(err.to_string()))?;

        let raw: RawTokenResponse = resp
            .json()
            .await
            .map_err(|err| YtmError::Client(err.to_string()))?;
        if let Some(error_code) = raw.error {
            return match error_code.as_str() {
                "authorization_pending" => Ok(DevicePollOutcome::Pending),
                "slow_down" => Ok(DevicePollOutcome::SlowDown),
                other => Err(YtmError::Client(format!("помилка OAuth Device Flow: {other}"))),
            };
        }

        let access_token = raw
            .access_token
            .ok_or_else(|| YtmError::Client("OAuth відповідь не містить access_token".to_owned()))?;
        let expires_in = i64::try_from(raw.expires_in.unwrap_or(3_600)).unwrap_or(3_600);
        let token = OAuthToken {
            access_token,
            refresh_token: raw.refresh_token,
            token_type: raw.token_type.unwrap_or_else(|| "Bearer".to_owned()),
            expires_at_unix_secs: Timestamp::now().as_second().saturating_add(expires_in),
        };
        self.save_oauth_token(&token)?;
        info!("OAuth-токен успішно збережено в системний keyring");
        Ok(DevicePollOutcome::Authorized(token))
    }

    /// Оновлює прострочений OAuth access token через `refresh_token` у keyring.
    pub async fn refresh_oauth_token(&self) -> YtmResult<OAuthToken> {
        let cfg = self
            .oauth
            .as_ref()
            .ok_or_else(|| YtmError::InvalidQuery("OAuth Device Flow не налаштовано".to_owned()))?;
        let existing = self.load_oauth_token()?.ok_or(YtmError::AuthRequired)?;
        let refresh = existing.refresh_token.clone().ok_or(YtmError::AuthRequired)?;

        let resp = self
            .http
            .post(&cfg.token_url)
            .form(&[
                ("client_id", cfg.client_id.as_str()),
                ("client_secret", cfg.client_secret.as_str()),
                ("refresh_token", refresh.as_str()),
                ("grant_type", "refresh_token"),
            ])
            .send()
            .await
            .map_err(|err| YtmError::Client(err.to_string()))?;
        if !resp.status().is_success() {
            return Err(YtmError::Client(format!(
                "оновлення OAuth-токена повернуло HTTP {}",
                resp.status()
            )));
        }
        let raw: RawTokenResponse = resp
            .json()
            .await
            .map_err(|err| YtmError::Client(err.to_string()))?;
        let access_token = raw
            .access_token
            .ok_or_else(|| YtmError::Client("відповідь refresh не містить access_token".to_owned()))?;
        let expires_in = i64::try_from(raw.expires_in.unwrap_or(3_600)).unwrap_or(3_600);
        let updated = OAuthToken {
            access_token,
            refresh_token: raw.refresh_token.or(Some(refresh)),
            token_type: raw.token_type.unwrap_or_else(|| "Bearer".to_owned()),
            expires_at_unix_secs: Timestamp::now().as_second().saturating_add(expires_in),
        };
        self.save_oauth_token(&updated)?;
        debug!("оновлено OAuth access token у системному keyring");
        Ok(updated)
    }

    /// Синхронізує збережені в keyring cookies із екземпляром `RustyPipe`.
    pub async fn sync_rustypipe_session(&self, rp: &RustyPipe) -> YtmResult<()> {
        if let Some(creds) = self.load_cookies()? {
            rp.user_auth_set_cookie(creds.cookie_header())
                .await
                .map_err(|err| YtmError::Client(err.to_string()))?;
            debug!("синхронізовано cookie-сесію з клієнтом RustyPipe");
        } else {
            rp.user_auth_remove_cookie()
                .await
                .map_err(|err| YtmError::Client(err.to_string()))?;
        }
        Ok(())
    }

    /// Повний вихід: очищає OAuth-токен та cookies із системного keyring.
    pub fn sign_out(&self) -> YtmResult<()> {
        self.vault
            .clear_ytm_oauth_token()
            .map_err(|err| YtmError::Client(err.to_string()))?;
        self.vault
            .clear_ytm_cookies()
            .map_err(|err| YtmError::Client(err.to_string()))?;
        info!("виконано вихід з акаунту YouTube Music");
        Ok(())
    }
}

#[derive(Debug, Deserialize)]
struct RawDeviceCodeResponse {
    device_code: String,
    user_code: String,
    verification_url: String,
    expires_in: u64,
    interval: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct RawTokenResponse {
    access_token: Option<String>,
    refresh_token: Option<String>,
    token_type: Option<String>,
    expires_in: Option<u64>,
    error: Option<String>,
}

/// Конвертує Netscape `cookies.txt` (фільтруючи `.youtube.com` / `.google.com`) у заголовок `Cookie`.
#[must_use]
pub fn parse_netscape_cookies_txt(input: &str) -> String {
    let mut pairs = Vec::new();
    for line in input.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || (trimmed.starts_with('#') && !trimmed.starts_with("#HttpOnly_")) {
            continue;
        }
        let normalized = trimmed.strip_prefix("#HttpOnly_").unwrap_or(trimmed);
        let cols: Vec<&str> = normalized.split('\t').collect();
        if cols.len() < 7 {
            continue;
        }
        let domain = cols[0].to_ascii_lowercase();
        if !domain.ends_with("youtube.com") && !domain.ends_with("google.com") {
            continue;
        }
        let name = cols[5].trim();
        let value = cols[6].trim();
        if !name.is_empty() {
            pairs.push(format!("{name}={value}"));
        }
    }
    pairs.join("; ")
}

/// Витягує значення `SAPISID` або `__Secure-3PAPISID` із HTTP-заголовка `Cookie`.
#[must_use]
pub fn extract_sapisid(cookie_header: &str) -> Option<String> {
    let mut fallback_3p: Option<String> = None;
    for part in cookie_header.split(';') {
        let Some((name, val)) = part.split_once('=') else {
            continue;
        };
        let name = name.trim();
        let val = val.trim();
        if val.is_empty() {
            continue;
        }
        if name == "SAPISID" {
            return Some(val.to_owned());
        }
        if name == "__Secure-3PAPISID" && fallback_3p.is_none() {
            fallback_3p = Some(val.to_owned());
        }
    }
    fallback_3p
}

/// Обчислює InnerTube-заголовок `SAPISIDHASH <unix_secs>_<sha1_hex>`.
#[must_use]
pub fn compute_sapisidhash(sapisid: &str, origin: &str, unix_secs: u64) -> String {
    let payload = format!("{unix_secs} {sapisid} {origin}");
    let digest = sha1_hex(payload.as_bytes());
    format!("SAPISIDHASH {unix_secs}_{digest}")
}

/// Чистий pure-Rust SHA-1 (RFC 3174) для обчислення `SAPISIDHASH` без зайвих залежностей.
fn sha1_hex(data: &[u8]) -> String {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for (i, &word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(word);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999_u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1_u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC_u32),
                _ => (b ^ c ^ d, 0xCA62_C1D6_u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }

        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = String::with_capacity(40);
    for h in [h0, h1, h2, h3, h4] {
        let _ = write!(out, "{h:08x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::thread;

    use super::*;

    #[test]
    fn sha1_and_sapisidhash_match_rfc3174_vectors() {
        assert_eq!(sha1_hex(b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(
            sha1_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
        let hash = compute_sapisidhash("test_sapisid", YTM_ORIGIN, 1_700_000_000);
        assert!(hash.starts_with("SAPISIDHASH 1700000000_"));
        assert_eq!(hash.len(), "SAPISIDHASH 1700000000_".len() + 40);
    }

    #[test]
    fn netscape_cookies_parser_filters_youtube_and_google() {
        let sample = concat!(
            "# Netscape HTTP Cookie File\n",
            "#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t0\tSAPISID\tabc123\n",
            ".google.com\tTRUE\t/\tTRUE\t0\tSID\txyz789\n",
            ".example.org\tTRUE\t/\tFALSE\t0\tOTHER\tignored\n",
        );
        let header = parse_netscape_cookies_txt(sample);
        assert_eq!(header, "SAPISID=abc123; SID=xyz789");
        assert_eq!(extract_sapisid(&header).as_deref(), Some("abc123"));
    }

    #[test]
    fn auth_manager_persists_cookies_in_vault_and_rejects_missing_sapisid() -> YtmResult<()> {
        let client = Client::builder()
            .no_proxy()
            .build()
            .map_err(|e| YtmError::Client(e.to_string()))?;
        let manager = YtmAuthManager::new(SecretVault::in_memory(), client);
        assert_eq!(manager.status()?, AuthStatus::SignedOut);

        assert!(manager.save_cookie_header("SID=only_sid").is_err());
        let creds = manager.save_cookie_header("__Secure-3PAPISID=sec999; SID=ok")?;
        assert_eq!(creds.sapisid(), "sec999");
        assert_eq!(manager.status()?, AuthStatus::Cookie);

        manager.sign_out()?;
        assert_eq!(manager.status()?, AuthStatus::SignedOut);
        Ok(())
    }

    #[tokio::test]
    async fn oauth_device_flow_requests_code_polls_and_saves_token() -> YtmResult<()> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| YtmError::Client(e.to_string()))?;
        let addr = listener
            .local_addr()
            .map_err(|e| YtmError::Client(e.to_string()))?;
        let poll_count = Arc::new(AtomicUsize::new(0));
        let poll_ref = Arc::clone(&poll_count);

        let handle = thread::spawn(move || {
            for _ in 0..3 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let body = if req.starts_with("POST /device/code") {
                    r#"{"device_code":"dev-1","user_code":"ABCD-EFGH","verification_url":"https://www.google.com/device","expires_in":1800,"interval":5}"#
                } else if poll_ref.fetch_add(1, Ordering::AcqRel) == 0 {
                    r#"{"error":"authorization_pending"}"#
                } else {
                    r#"{"access_token":"ya29.ok","refresh_token":"1//ref","token_type":"Bearer","expires_in":3600}"#
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let client = Client::builder()
            .no_proxy()
            .build()
            .map_err(|e| YtmError::Client(e.to_string()))?;
        let cfg = OAuthDeviceFlowConfig {
            client_id: "cid".to_owned(),
            client_secret: "csec".to_owned(),
            scope: "youtube".to_owned(),
            device_code_url: format!("http://{addr}/device/code"),
            token_url: format!("http://{addr}/token"),
        };
        let manager = YtmAuthManager::new(SecretVault::in_memory(), client).with_oauth_config(cfg);

        let prompt = manager.request_oauth_device_code().await?;
        assert_eq!(prompt.user_code, "ABCD-EFGH");
        assert_eq!(manager.poll_oauth_device_token(&prompt).await?, DevicePollOutcome::Pending);
        let outcome = manager.poll_oauth_device_token(&prompt).await?;
        assert!(matches!(outcome, DevicePollOutcome::Authorized(ref t) if t.access_token == "ya29.ok"));
        assert_eq!(manager.status()?, AuthStatus::OAuth);

        let _ = handle.join();
        Ok(())
    }
}
