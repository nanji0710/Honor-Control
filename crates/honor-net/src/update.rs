//! Self-update support for HonorMagicBook Helper.
//!
//! Ports the pure and networking parts of `Features/Updates/ApplicationUpdateService.cs` and
//! `ApplicationUpdateWatcher.cs`. Installation through UAC is intentionally left to the
//! application/platform layer: [`replace_executable`] performs only the in-place attempt and
//! reports a structured outcome.

use std::fmt;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, LOCATION, USER_AGENT};
use reqwest::{Client, Response, StatusCode, Url};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::proxy::{self, SystemProxyRoute};

/// Startup argument for the new build: wait for the previous process to exit.
pub const RESTART_ARGUMENT: &str = "--restart-after";

pub const REPOSITORY: &str = "rd-zzzz/Honor-MagicBook-Helper";
pub const ASSET_NAME: &str = "HonorMagicBookHelper.exe";
pub const USER_AGENT_VALUE: &str = "HonorMagicBookHelper/1.0";
pub const ACCEPT_VALUE: &str = "application/vnd.github+json";

pub const LATEST_RELEASE_API_URL: &str =
    "https://api.github.com/repos/rd-zzzz/Honor-MagicBook-Helper/releases/latest";
pub const LATEST_RELEASE_PAGE_URL: &str =
    "https://github.com/rd-zzzz/Honor-MagicBook-Helper/releases/latest";
pub const RELEASES_PAGE_URL: &str = "https://github.com/rd-zzzz/Honor-MagicBook-Helper/releases";

/// GitHub hosts that may serve the release asset bytes (the API answer names github.com, the
/// redirect that serves bytes goes to one of the asset stores).
pub const RELEASE_ASSET_HOSTS: [&str; 3] = [
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

pub const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the release file may take to answer headers (whole redirect chain).
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(120);
/// Maximum silence between two body reads.
pub const STALL_TIMEOUT: Duration = Duration::from_secs(60);
/// Whole transfer budget.
pub const TOTAL_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// Proxy attempt cap, leaving time for a direct retry after a connection failure.
pub const PROXY_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(10);

pub const BACKUP_SUFFIX: &str = ".old";
pub const TEMP_SUFFIX: &str = ".new";
pub const MIN_DOWNLOAD_SIZE: u64 = 1024 * 1024;

/// Background watcher schedule: first check is deferred, later checks run every 6 hours.
pub const WATCHER_FIRST_DELAY: Duration = Duration::from_secs(2 * 60);
pub const WATCHER_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

const MAX_REDIRECTS: usize = 10;

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("GitHub rate limit reached for this address.")]
    RateLimited,
    #[error("network error: {0}")]
    Network(#[from] reqwest::Error),
    #[error("the request timed out")]
    Timeout,
    #[error("the server sent nothing for {0} seconds: the download was stopped")]
    Stalled(u64),
    #[error("invalid data: {0}")]
    InvalidData(String),
    #[error("HTTP status {0}")]
    HttpStatus(u16),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("invalid URL: {0}")]
    InvalidUrl(String),
    #[error("the application path is unavailable or is not an exe")]
    InvalidTarget,
}

/// A 2-4 component numeric version. Missing components are zero, matching the versions used
/// in tags like `v3.3.0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub build: u32,
    pub revision: u32,
}

impl Version {
    pub const fn new(major: u32, minor: u32, build: u32) -> Self {
        Self {
            major,
            minor,
            build,
            revision: 0,
        }
    }

    /// Parses a release tag (`v3.3.0`, `3.3.0-rc1`, `3.3.0+abc`). At least two numeric
    /// components are required, like `System.Version.TryParse`.
    pub fn parse(text: &str) -> Option<Self> {
        let value = text.trim().trim_start_matches(|ch| ch == 'v' || ch == 'V');
        let cut = value
            .find(|ch| matches!(ch, '-' | '+' | ' '))
            .unwrap_or(value.len());
        let core = &value[..cut];
        let parts: Vec<&str> = core.split('.').collect();
        if parts.len() < 2 || parts.len() > 4 {
            return None;
        }
        let mut numbers = [0u32; 4];
        for (index, part) in parts.iter().enumerate() {
            if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            let number: u32 = part.parse().ok()?;
            if number > i32::MAX as u32 {
                return None;
            }
            numbers[index] = number;
        }
        Some(Self {
            major: numbers[0],
            minor: numbers[1],
            build: numbers[2],
            revision: numbers[3],
        })
    }

    pub fn current() -> Self {
        Self::parse(env!("CARGO_PKG_VERSION")).unwrap_or_default()
    }
}

impl fmt::Display for Version {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.revision != 0 {
            write!(
                formatter,
                "{}.{}.{}.{}",
                self.major, self.minor, self.build, self.revision
            )
        } else {
            write!(formatter, "{}.{}.{}", self.major, self.minor, self.build)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplicationUpdate {
    pub version: Version,
    pub download_url: Url,
    pub release_page_url: Url,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplicationUpdateCheck {
    pub latest_version: Option<Version>,
    pub update: Option<ApplicationUpdate>,
}

/// What the update is doing at the moment; callers turn this into one line of text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplicationUpdatePhase {
    Connecting,
    Downloading,
    Verifying,
    Installing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApplicationUpdateProgress {
    pub phase: ApplicationUpdatePhase,
    pub percent: u32,
    pub received: u64,
    pub total: u64,
}

pub fn is_valid_sha256_hex(sha256: Option<&str>) -> bool {
    sha256.is_some_and(|value| {
        value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
    })
}

/// Validates the release asset entry before it is trusted for download.
///
/// The download URL has to be exactly the release URL for this tag and asset, the size has to
/// be positive and the digest a full SHA-256 hex string.
pub fn is_valid_release_asset(
    tag: Option<&str>,
    asset_name: Option<&str>,
    download_url: Option<&str>,
    size: i64,
    sha256: Option<&str>,
) -> bool {
    let Some(tag) = tag else { return false };
    if tag.trim().is_empty()
        || tag
            .chars()
            .any(|ch| matches!(ch, '/' | '\\' | '?' | '#' | ' '))
        || tag.contains("..")
    {
        return false;
    }
    let Some(asset_name) = asset_name else {
        return false;
    };
    if !asset_name.eq_ignore_ascii_case(ASSET_NAME) {
        return false;
    }
    let Some(download_url) = download_url else {
        return false;
    };
    let expected = format!("https://github.com/{REPOSITORY}/releases/download/{tag}/{ASSET_NAME}");
    download_url.eq_ignore_ascii_case(&expected) && size > 0 && is_valid_sha256_hex(sha256)
}

pub fn is_release_asset_host(host: &str) -> bool {
    RELEASE_ASSET_HOSTS
        .iter()
        .any(|domain| crate::is_host_within(host, domain))
}

pub fn is_valid_release_page_url(url: &Url) -> bool {
    url.scheme().eq_ignore_ascii_case("https")
        && url
            .host_str()
            .is_some_and(|host| crate::is_host_within(host, "github.com"))
}

/// Parses the `/releases/latest` JSON. Pure so all decisions can be tested offline.
pub fn parse_release_response(root: &Value, current_version: Version) -> ApplicationUpdateCheck {
    let tag = root.get("tag_name").and_then(Value::as_str);
    let Some(latest_version) = tag.and_then(Version::parse) else {
        return ApplicationUpdateCheck {
            latest_version: None,
            update: None,
        };
    };
    if latest_version <= current_version {
        return ApplicationUpdateCheck {
            latest_version: Some(latest_version),
            update: None,
        };
    }

    let draft = root.get("draft").and_then(Value::as_bool).unwrap_or(false);
    let prerelease = root.get("prerelease").and_then(Value::as_bool).unwrap_or(false);
    if draft || prerelease {
        return ApplicationUpdateCheck {
            latest_version: Some(latest_version),
            update: None,
        };
    }

    let Some(assets) = root.get("assets").and_then(Value::as_array) else {
        return ApplicationUpdateCheck {
            latest_version: Some(latest_version),
            update: None,
        };
    };

    let default_page = Url::parse(LATEST_RELEASE_PAGE_URL).expect("constant release page URL");
    for asset in assets {
        let asset_name = asset.get("name").and_then(Value::as_str);
        if !asset_name.is_some_and(|name| name.eq_ignore_ascii_case(ASSET_NAME)) {
            continue;
        }
        let download_text = asset
            .get("browser_download_url")
            .and_then(Value::as_str);
        let size = asset.get("size").and_then(Value::as_i64).unwrap_or(0);
        let digest = asset.get("digest").and_then(Value::as_str);
        let sha256 = digest.and_then(|value| {
            value
                .get(..7)
                .filter(|prefix| prefix.eq_ignore_ascii_case("sha256:"))
                .map(|_| &value[7..])
        });

        if !is_valid_release_asset(tag, asset_name, download_text, size, sha256) {
            continue;
        }
        let Some(download_text) = download_text else {
            continue;
        };
        let Ok(download_url) = Url::parse(download_text) else {
            continue;
        };

        let release_page_url = root
            .get("html_url")
            .and_then(Value::as_str)
            .and_then(|text| Url::parse(text).ok())
            .filter(is_valid_release_page_url)
            .unwrap_or_else(|| default_page.clone());

        return ApplicationUpdateCheck {
            latest_version: Some(latest_version),
            update: Some(ApplicationUpdate {
                version: latest_version,
                download_url,
                release_page_url,
                size: size as u64,
                sha256: sha256.unwrap_or_default().to_string(),
            }),
        };
    }

    ApplicationUpdateCheck {
        latest_version: Some(latest_version),
        update: None,
    }
}

/// GitHub's primary limit answers 403 with `x-ratelimit-remaining: 0`; the secondary limit
/// answers 429 without that header. A 403 with quota left (or without the header) is not the
/// limit and must not be reported as one.
pub fn is_rate_limited(status: u16, remaining: Option<&str>) -> bool {
    status == 429 || (status == 403 && remaining == Some("0"))
}

/// Background watcher state: reports whether a publish changed the available update.
#[derive(Debug, Default, Clone)]
pub struct WatcherState {
    available: Option<ApplicationUpdate>,
}

impl WatcherState {
    pub fn available(&self) -> Option<&ApplicationUpdate> {
        self.available.as_ref()
    }

    /// Stores a check result; returns `true` when callers should raise their changed event.
    pub fn publish(&mut self, update: Option<ApplicationUpdate>) -> bool {
        let unchanged = match (&self.available, &update) {
            (Some(previous), Some(next)) => previous.version == next.version,
            (None, None) => true,
            _ => false,
        };
        if unchanged {
            return false;
        }
        self.available = update;
        true
    }
}

pub fn github_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(USER_AGENT, HeaderValue::from_static(USER_AGENT_VALUE));
    headers.insert(ACCEPT, HeaderValue::from_static(ACCEPT_VALUE));
    headers
}

struct RoutedClients {
    route: Option<SystemProxyRoute>,
    direct: Client,
    proxied: Option<Client>,
}

impl RoutedClients {
    fn build(
        route: Option<SystemProxyRoute>,
        connect_timeout: Duration,
        decompress: bool,
    ) -> Result<Self, UpdateError> {
        let mut direct = proxy::manual_redirect_direct()?.connect_timeout(connect_timeout);
        let mut proxied = match &route {
            Some(route) => Some(
                proxy::manual_redirect_proxied(&route.proxy)?
                    .connect_timeout(connect_timeout),
            ),
            None => None,
        };
        if !decompress {
            direct = direct.no_gzip().no_deflate();
            if let Some(builder) = proxied.take() {
                proxied = Some(builder.no_gzip().no_deflate());
            }
        }
        Ok(Self {
            route,
            direct: direct.build()?,
            proxied: match proxied {
                Some(builder) => Some(builder.build()?),
                None => None,
            },
        })
    }

    async fn send_direct(
        &self,
        url: Url,
        headers: &HeaderMap,
        deadline: Instant,
    ) -> Result<Response, UpdateError> {
        let remaining = remaining_until(deadline)?;
        let future = self.direct.get(url).headers(headers.clone()).send();
        match tokio::time::timeout(remaining, future).await {
            Ok(Ok(response)) => Ok(response),
            Ok(Err(error)) if error.is_timeout() => Err(UpdateError::Timeout),
            Ok(Err(error)) => Err(UpdateError::Network(error)),
            Err(_) => Err(UpdateError::Timeout),
        }
    }

    /// Sends a GET, re-evaluating the proxy route for every redirect hop. A matching proxy
    /// entry is tried for at most `proxy_attempt_timeout`; if it cannot deliver a response,
    /// only connection/timeout failures fall back to a direct request for that hop.
    async fn send_routed(
        &self,
        mut url: Url,
        headers: &HeaderMap,
        deadline: Instant,
        proxy_attempt_timeout: Duration,
    ) -> Result<(Url, Response), UpdateError> {
        let mut redirects = 0usize;
        loop {
            let remaining = remaining_until(deadline)?;
            let use_proxy = self
                .route
                .as_ref()
                .is_some_and(|route| !route.is_bypassed(&url));
            let response = if use_proxy {
                let proxied = self
                    .proxied
                    .as_ref()
                    .expect("proxied client exists when route exists");
                let attempt = proxy_attempt_timeout.min(remaining);
                let future = proxied.get(url.clone()).headers(headers.clone()).send();
                match tokio::time::timeout(attempt, future).await {
                    Ok(Ok(response)) => response,
                    Ok(Err(error)) if proxy::is_reqwest_connection_failure(&error) => {
                        if Instant::now() >= deadline {
                            return Err(UpdateError::Timeout);
                        }
                        self.send_direct(url.clone(), headers, deadline).await?
                    }
                    Ok(Err(error)) => return Err(UpdateError::Network(error)),
                    Err(_) => {
                        if Instant::now() >= deadline {
                            return Err(UpdateError::Timeout);
                        }
                        self.send_direct(url.clone(), headers, deadline).await?
                    }
                }
            } else {
                self.send_direct(url.clone(), headers, deadline).await?
            };

            let status = response.status();
            if matches!(
                status,
                StatusCode::MOVED_PERMANENTLY
                    | StatusCode::FOUND
                    | StatusCode::SEE_OTHER
                    | StatusCode::TEMPORARY_REDIRECT
                    | StatusCode::PERMANENT_REDIRECT
            ) {
                if let Some(location) = response
                    .headers()
                    .get(LOCATION)
                    .and_then(|value| value.to_str().ok())
                {
                    let next = url.join(location).map_err(|error| {
                        UpdateError::InvalidData(format!("invalid redirect target: {error}"))
                    })?;
                    redirects += 1;
                    if redirects > MAX_REDIRECTS {
                        return Err(UpdateError::InvalidData("too many redirects".into()));
                    }
                    url = next;
                    continue;
                }
            }
            return Ok((url, response));
        }
    }
}

fn remaining_until(deadline: Instant) -> Result<Duration, UpdateError> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|remaining| !remaining.is_zero())
        .ok_or(UpdateError::Timeout)
}

async fn check_async(
    api_url: Url,
    route: Option<SystemProxyRoute>,
    deadline: Instant,
    current_version: Version,
) -> Result<ApplicationUpdateCheck, UpdateError> {
    let clients = RoutedClients::build(route, CHECK_TIMEOUT, true)?;
    let headers = github_headers();
    let (_, response) = clients
        .send_routed(api_url, &headers, deadline, PROXY_ATTEMPT_TIMEOUT)
        .await?;
    let status = response.status();
    if !status.is_success() {
        let remaining = response
            .headers()
            .get("x-ratelimit-remaining")
            .and_then(|value| value.to_str().ok());
        if is_rate_limited(status.as_u16(), remaining) {
            return Err(UpdateError::RateLimited);
        }
        return Ok(ApplicationUpdateCheck {
            latest_version: None,
            update: None,
        });
    }

    let remaining = remaining_until(deadline)?;
    let body = tokio::time::timeout(remaining, response.bytes())
        .await
        .map_err(|_| UpdateError::Timeout)?
        .map_err(UpdateError::Network)?;
    let root: Value = serde_json::from_slice(&body)
        .map_err(|error| UpdateError::InvalidData(format!("invalid GitHub response: {error}")))?;
    Ok(parse_release_response(&root, current_version))
}

/// Checks the latest GitHub release within the 30 second budget.
pub fn check_for_update(current_version: Version) -> Result<ApplicationUpdateCheck, UpdateError> {
    let api_url = Url::parse(LATEST_RELEASE_API_URL)
        .map_err(|error| UpdateError::InvalidUrl(error.to_string()))?;
    let deadline = Instant::now() + CHECK_TIMEOUT;
    let route = proxy::active_system_proxy_route(&api_url);
    let runtime = crate::build_runtime()?;
    runtime.block_on(check_async(api_url, route, deadline, current_version))
}

fn emit<P: FnMut(ApplicationUpdateProgress)>(
    progress: &mut Option<P>,
    value: ApplicationUpdateProgress,
) {
    if let Some(callback) = progress.as_mut() {
        callback(value);
    }
}

struct CleanupFile(Option<PathBuf>);

impl CleanupFile {
    fn new(path: &Path) -> Self {
        Self(Some(path.to_path_buf()))
    }

    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for CleanupFile {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_file(path);
        }
    }
}

async fn download_update_async<P: FnMut(ApplicationUpdateProgress)>(
    update: &ApplicationUpdate,
    destination: &Path,
    route: Option<SystemProxyRoute>,
    total_deadline: Instant,
    progress: &mut Option<P>,
) -> Result<(), UpdateError> {
    emit(
        progress,
        ApplicationUpdateProgress {
            phase: ApplicationUpdatePhase::Connecting,
            percent: 0,
            received: 0,
            total: 0,
        },
    );

    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }

    let clients = RoutedClients::build(route, CONNECT_TIMEOUT, false)?;
    let headers = HeaderMap::new();
    let header_deadline = (Instant::now() + CONNECT_TIMEOUT).min(total_deadline);
    let (final_url, mut response) = clients
        .send_routed(
            update.download_url.clone(),
            &headers,
            header_deadline,
            PROXY_ATTEMPT_TIMEOUT,
        )
        .await?;

    let final_host = final_url.host_str().unwrap_or_default();
    if final_host.is_empty() || !is_release_asset_host(final_host) {
        return Err(UpdateError::InvalidData(format!(
            "the update file came from a foreign address ({final_host})"
        )));
    }
    if !response.status().is_success() {
        return Err(UpdateError::HttpStatus(response.status().as_u16()));
    }

    let total = response.content_length().unwrap_or(update.size);
    let mut cleanup = CleanupFile::new(destination);
    let mut file = fs::File::create(destination)?;
    let mut written: u64 = 0;
    let mut last_percent: Option<u32> = None;

    loop {
        let remaining = remaining_until(total_deadline)?;
        let wait = STALL_TIMEOUT.min(remaining);
        let chunk = match tokio::time::timeout(wait, response.chunk()).await {
            Ok(Ok(Some(chunk))) => chunk,
            Ok(Ok(None)) => break,
            Ok(Err(error)) => return Err(UpdateError::Network(error)),
            Err(_) => {
                // Distinguish a stalled server from the total transfer budget expiring.
                if Instant::now() >= total_deadline {
                    return Err(UpdateError::Timeout);
                }
                return Err(UpdateError::Stalled(STALL_TIMEOUT.as_secs()));
            }
        };

        let chunk_len = chunk.len() as u64;
        if update.size > 0 && written + chunk_len > update.size {
            drop(file);
            return Err(UpdateError::InvalidData(
                "the downloaded update exceeded the size announced by the release".into(),
            ));
        }
        file.write_all(&chunk)?;
        written += chunk_len;

        let percent = if total > 0 {
            ((written as u128 * 100 / total as u128).min(100)) as u32
        } else {
            0
        };
        if last_percent == Some(percent) && written != total {
            continue;
        }
        last_percent = Some(percent);
        emit(
            progress,
            ApplicationUpdateProgress {
                phase: ApplicationUpdatePhase::Downloading,
                percent,
                received: written,
                total,
            },
        );
    }

    drop(file);
    cleanup.disarm();
    Ok(())
}

/// Downloads the release file only (connecting/downloading phases). Validation is in
/// [`validate_downloaded_application`].
pub fn download_update_file<P: FnMut(ApplicationUpdateProgress)>(
    update: &ApplicationUpdate,
    destination: &Path,
    mut progress: Option<P>,
) -> Result<(), UpdateError> {
    let total_deadline = Instant::now() + TOTAL_DOWNLOAD_TIMEOUT;
    let route = proxy::active_system_proxy_route(&update.download_url);
    let runtime = crate::build_runtime()?;
    runtime.block_on(download_update_async(
        update,
        destination,
        route,
        total_deadline,
        &mut progress,
    ))
}

pub fn sha256_file_hex(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 81920];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for byte in digest {
        hex.push(HEX[(byte >> 4) as usize] as char);
        hex.push(HEX[(byte & 0x0F) as usize] as char);
    }
    Ok(hex)
}

/// Validates the downloaded file: exact size, at least 1 MiB, MZ header, SHA-256 and PE
/// FileVersion major/minor/build matching the release tag.
pub fn validate_downloaded_application(
    path: &Path,
    update: &ApplicationUpdate,
) -> Result<(), UpdateError> {
    let metadata = fs::metadata(path)?;
    if update.size == 0 || metadata.len() != update.size {
        return Err(UpdateError::InvalidData(
            "the downloaded update size does not match the release asset".into(),
        ));
    }

    let mut header = [0u8; 2];
    {
        let mut file = fs::File::open(path)?;
        if metadata.len() < MIN_DOWNLOAD_SIZE {
            return Err(UpdateError::InvalidData(
                "the downloaded update file is invalid".into(),
            ));
        }
        file.read_exact(&mut header)?;
    }
    if &header != b"MZ" {
        return Err(UpdateError::InvalidData(
            "the downloaded update file is invalid".into(),
        ));
    }

    if !is_valid_sha256_hex(Some(&update.sha256)) {
        return Err(UpdateError::InvalidData(
            "the release is missing a valid SHA-256 checksum".into(),
        ));
    }
    let actual = sha256_file_hex(path)?;
    if !actual.eq_ignore_ascii_case(&update.sha256) {
        return Err(UpdateError::InvalidData(
            "the application update checksum does not match".into(),
        ));
    }

    let Some(file_version) = read_pe_file_version(path) else {
        return Err(UpdateError::InvalidData(
            "the downloaded application version does not match the release".into(),
        ));
    };
    if !file_version_matches(file_version, update.version) {
        return Err(UpdateError::InvalidData(
            "the downloaded application version does not match the release".into(),
        ));
    }
    Ok(())
}

/// C# compares major/minor/build only; the revision is allowed to differ.
pub fn file_version_matches(file_version: Version, release_version: Version) -> bool {
    file_version.major == release_version.major
        && file_version.minor == release_version.minor
        && file_version.build == release_version.build
}

/// Downloads, verifies and reports the Verifying phase. File replacement is separate.
pub fn download_and_verify_update<P: FnMut(ApplicationUpdateProgress)>(
    update: &ApplicationUpdate,
    destination: &Path,
    mut progress: Option<P>,
) -> Result<(), UpdateError> {
    download_update_file(update, destination, progress.as_mut())?;
    emit(
        &mut progress,
        ApplicationUpdateProgress {
            phase: ApplicationUpdatePhase::Verifying,
            percent: 100,
            received: update.size,
            total: update.size,
        },
    );
    validate_downloaded_application(destination, update)
}

fn append_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut value = path.as_os_str().to_os_string();
    value.push(suffix);
    PathBuf::from(value)
}

/// `<target>.<version>.old`
pub fn backup_path(target: &Path, version_text: &str) -> PathBuf {
    append_suffix(target, &format!(".{version_text}{BACKUP_SUFFIX}"))
}

/// `<target>.<version>-<tick>.old`, used when the default backup name is occupied.
pub fn unique_backup_path(target: &Path, version_text: &str, tick_suffix: &str) -> PathBuf {
    append_suffix(
        target,
        &format!(".{version_text}-{tick_suffix}{BACKUP_SUFFIX}"),
    )
}

/// `<target>.new`, the staging copy in the target directory.
pub fn staging_path(target: &Path) -> PathBuf {
    append_suffix(target, TEMP_SUFFIX)
}

/// Finds an orphaned backup to restore before an update. Runs before backup selection so a
/// retry after an interrupted replace cannot delete the only copy of the old exe.
pub fn find_restore_candidate(
    target: &Path,
    default_backup: &Path,
    exists: &dyn Fn(&Path) -> bool,
    enumerate_backups: &dyn Fn(&Path) -> Vec<PathBuf>,
) -> Option<PathBuf> {
    if exists(target) {
        return None;
    }
    if exists(default_backup) {
        return Some(default_backup.to_path_buf());
    }
    enumerate_backups(target)
        .into_iter()
        .find(|candidate| exists(candidate))
}

/// Chooses the backup path. When the target is missing the default backup must never be
/// deleted (it may be the only copy of the previous build).
pub fn select_backup_path(
    target: &Path,
    version_text: &str,
    tick_suffix: &str,
    target_exists: bool,
    try_delete: &mut dyn FnMut(&Path) -> bool,
    exists: &dyn Fn(&Path) -> bool,
) -> PathBuf {
    let default_backup = backup_path(target, version_text);
    if !target_exists {
        return if exists(&default_backup) {
            unique_backup_path(target, version_text, tick_suffix)
        } else {
            default_backup
        };
    }
    let _ = try_delete(&default_backup);
    if exists(&default_backup) {
        unique_backup_path(target, version_text, tick_suffix)
    } else {
        default_backup
    }
}

/// Backup files next to the target, newest first (ties ordered by path for determinism).
pub fn enumerate_backups(target: &Path) -> Vec<PathBuf> {
    let Some(directory) = target.parent() else {
        return Vec::new();
    };
    let Some(file_name) = target.file_name().and_then(|name| name.to_str()) else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    let prefix = format!("{file_name}.");
    let mut backups: Vec<(SystemTime, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if name.len() < prefix.len() + BACKUP_SUFFIX.len() {
            continue;
        }
        let starts = name
            .get(..prefix.len())
            .is_some_and(|value| value.eq_ignore_ascii_case(&prefix));
        let ends = name
            .get(name.len() - BACKUP_SUFFIX.len()..)
            .is_some_and(|value| value.eq_ignore_ascii_case(BACKUP_SUFFIX));
        if !starts || !ends {
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .unwrap_or(UNIX_EPOCH);
        backups.push((modified, path));
    }
    backups.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.1.cmp(&right.1)));
    backups.into_iter().map(|(_, path)| path).collect()
}

pub fn try_delete_file(path: &Path) -> bool {
    match fs::metadata(path) {
        Ok(metadata) => {
            if metadata.permissions().readonly() {
                let mut permissions = metadata.permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                permissions.set_readonly(false);
                let _ = fs::set_permissions(path, permissions);
            }
            let _ = fs::remove_file(path);
        }
        Err(_) => {
            // File.Exists is false for a missing or unreadable path; nothing to delete counts
            // as deleted, matching TryDeleteFileReturn.
            return true;
        }
    }
    !path.exists()
}

fn try_restore(backup: &Path, target: &Path) {
    if backup.exists() && !target.exists() {
        let _ = fs::rename(backup, target);
    }
}

/// Resolves the packaged exe path used for self-update; script hosts and test binaries are
/// rejected because replacing them makes no sense.
pub fn current_target_path() -> Result<PathBuf, UpdateError> {
    let path = std::env::current_exe()?;
    validate_target_path(&path)
}

pub fn validate_target_path(path: &Path) -> Result<PathBuf, UpdateError> {
    let is_exe = path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"));
    if !is_exe {
        return Err(UpdateError::InvalidTarget);
    }
    Ok(path.to_path_buf())
}

/// Structured result of the in-place replacement attempt. Elevated fallback is deliberately
/// outside this function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplaceStatus {
    Replaced,
    ReplacedByRename,
    NeedsElevation { error_code: Option<u32>, message: String },
    Failed { error_code: Option<u32>, message: String },
}

impl ReplaceStatus {
    pub fn succeeded(&self) -> bool {
        matches!(self, Self::Replaced | Self::ReplacedByRename)
    }
}

fn io_error_status(error: &io::Error, context: &str) -> ReplaceStatus {
    let code = error.raw_os_error().map(|value| value as u32);
    let message = format!("{context}: {error}");
    if error.kind() == io::ErrorKind::PermissionDenied {
        ReplaceStatus::NeedsElevation {
            error_code: code,
            message,
        }
    } else {
        ReplaceStatus::Failed {
            error_code: code,
            message,
        }
    }
}

/// Replaces `target` with `downloaded`, keeping the old file at `backup`.
///
/// The copy goes to `<target>.new` first, then `ReplaceFileW` swaps it in. A filesystem that
/// refuses `ReplaceFileW` (or non-Windows builds) uses a rename pair that restores the backup
/// if the second move fails. Access-denied failures return [`ReplaceStatus::NeedsElevation`]
/// so the application can hand this to its elevated path.
pub fn replace_executable(downloaded: &Path, target: &Path, backup: &Path) -> ReplaceStatus {
    if !target.exists() {
        try_restore(backup, target);
    }
    let staging = staging_path(target);

    // The copy is the first thing that fails in a protected directory, and nothing has been
    // touched at that point.
    if let Err(error) = fs::copy(downloaded, &staging) {
        let _ = fs::remove_file(&staging);
        return io_error_status(&error, "could not copy the update into the application folder");
    }

    if target.exists() {
        #[cfg(windows)]
        {
            match replace_file_windows(target, &staging, backup) {
                Ok(()) => {
                    hide_backup(backup);
                    return ReplaceStatus::Replaced;
                }
                Err(error_code) => {
                    let message = format!(
                        "ReplaceFileW failed with Win32 error {error_code}"
                    );
                    if is_elevation_error(error_code) {
                        let _ = fs::remove_file(&staging);
                        return ReplaceStatus::NeedsElevation {
                            error_code: Some(error_code),
                            message,
                        };
                    }
                    // Filesystems that do not support ReplaceFileW fall through to rename.
                }
            }
        }
    }

    match rename_fallback(&staging, target, backup) {
        Ok(()) => {
            hide_backup(backup);
            ReplaceStatus::ReplacedByRename
        }
        Err(error) => {
            let _ = fs::remove_file(&staging);
            io_error_status(&error, "could not replace the application file")
        }
    }
}

#[cfg(windows)]
fn replace_file_windows(target: &Path, staging: &Path, backup: &Path) -> Result<(), u32> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{ReplaceFileW, REPLACE_FILE_FLAGS};

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    let target_w = wide(target);
    let staging_w = wide(staging);
    let backup_w = wide(backup);
    let result = unsafe {
        ReplaceFileW(
            PCWSTR(target_w.as_ptr()),
            PCWSTR(staging_w.as_ptr()),
            PCWSTR(backup_w.as_ptr()),
            REPLACE_FILE_FLAGS(0),
            None,
            None,
        )
    };
    result.map_err(|error| {
        let code = error.code().0 as u32;
        if code & 0xFFFF_0000 == 0x8007_0000 {
            code & 0xFFFF
        } else {
            code
        }
    })
}

#[cfg(windows)]
fn is_elevation_error(code: u32) -> bool {
    // ERROR_ACCESS_DENIED, ERROR_PRIVILEGE_NOT_HELD, ERROR_WRITE_PROTECT
    matches!(code, 5 | 1314 | 19)
}

fn rename_fallback(staging: &Path, target: &Path, backup: &Path) -> io::Result<()> {
    if backup.exists() {
        fs::remove_file(backup)?;
    }
    fs::rename(target, backup)?;
    match fs::rename(staging, target) {
        Ok(()) => Ok(()),
        Err(error) => {
            // Roll back so the application never disappears from its folder.
            let _ = fs::rename(backup, target);
            Err(error)
        }
    }
}

/// Marks the backup hidden on Windows (best effort; failure does not fail the update).
pub fn hide_backup(backup: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::core::PCWSTR;
        use windows::Win32::Storage::FileSystem::{
            GetFileAttributesW, SetFileAttributesW, FILE_ATTRIBUTE_HIDDEN,
            FILE_FLAGS_AND_ATTRIBUTES,
        };
        let wide: Vec<u16> = backup
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let attributes = GetFileAttributesW(PCWSTR(wide.as_ptr()));
            if attributes != u32::MAX {
                let _ = SetFileAttributesW(
                    PCWSTR(wide.as_ptr()),
                    FILE_FLAGS_AND_ATTRIBUTES(attributes | FILE_ATTRIBUTE_HIDDEN.0),
                );
            }
        }
    }
    #[cfg(not(windows))]
    let _ = backup;
}

/// Convenience orchestration around [`replace_executable`]: restores an orphaned backup,
/// picks the backup name and performs the in-place replacement. The second tuple element is
/// the backup path that was selected (also useful to the elevated fallback).
pub fn apply_downloaded_update(
    downloaded: &Path,
    target: &Path,
    version_text: &str,
    tick_suffix: &str,
) -> Result<(ReplaceStatus, PathBuf), UpdateError> {
    let default_backup = backup_path(target, version_text);
    if let Some(candidate) = find_restore_candidate(
        target,
        &default_backup,
        &|path| path.exists(),
        &enumerate_backups,
    ) {
        if let Err(error) = fs::rename(&candidate, target) {
            if error.kind() == io::ErrorKind::PermissionDenied {
                return Ok((
                    ReplaceStatus::NeedsElevation {
                        error_code: error.raw_os_error().map(|code| code as u32),
                        message: "could not restore the previous application build before updating"
                            .into(),
                    },
                    candidate,
                ));
            }
            return Err(UpdateError::Io(error));
        }
    }

    let backup = select_backup_path(
        target,
        version_text,
        tick_suffix,
        target.exists(),
        &mut |path| try_delete_file(path),
        &|path| path.exists(),
    );
    let status = replace_executable(downloaded, target, &backup);
    Ok((status, backup))
}

/// Arguments passed to the new build so it can wait for the old process to exit.
pub fn restart_arguments(previous_pid: u32) -> [String; 2] {
    [RESTART_ARGUMENT.to_string(), previous_pid.to_string()]
}

/// Starts the replaced build from the current process, inheriting normal user rights.
pub fn spawn_updated_application(
    target: &Path,
    previous_pid: u32,
) -> io::Result<std::process::Child> {
    let mut command = std::process::Command::new(target);
    command.arg(RESTART_ARGUMENT).arg(previous_pid.to_string());
    if let Some(directory) = target.parent() {
        command.current_dir(directory);
    }
    command.spawn()
}

/// Root for downloaded application update files:
/// `%LOCALAPPDATA%\HonorMagicBookHelper\AppUpdates`.
pub fn update_root() -> PathBuf {
    local_app_data_dir()
        .join("HonorMagicBookHelper")
        .join("AppUpdates")
}

/// `%LOCALAPPDATA%\HonorMagicBookHelper\DriverUpdates`.
pub fn driver_update_root() -> PathBuf {
    local_app_data_dir()
        .join("HonorMagicBookHelper")
        .join("DriverUpdates")
}

fn local_app_data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(|profile| PathBuf::from(profile).join("AppData").join("Local")))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// `<update_root>\<version>\HonorMagicBookHelper.exe`
pub fn update_download_path(version: Version) -> PathBuf {
    update_root()
        .join(version.to_string())
        .join(ASSET_NAME)
}

/// Removes traces of a past update: backups next to the target, the staging `.new` file and
/// the downloaded update/driver staging roots. Best effort.
pub fn remove_update_leftovers(target_path: &Path) {
    if let Some(directory) = target_path.parent() {
        if let Some(file_name) = target_path.file_name().and_then(|name| name.to_str()) {
            let prefix = format!("{file_name}.");
            let mut leftovers = Vec::new();
            if let Ok(entries) = fs::read_dir(directory) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                        continue;
                    };
                    let matches_backup = name.len() >= prefix.len() + BACKUP_SUFFIX.len()
                        && name
                            .get(..prefix.len())
                            .is_some_and(|start| start.eq_ignore_ascii_case(&prefix))
                        && name
                            .get(name.len() - BACKUP_SUFFIX.len()..)
                            .is_some_and(|end| end.eq_ignore_ascii_case(BACKUP_SUFFIX));
                    if matches_backup {
                        leftovers.push(path);
                    }
                }
            }
            for leftover in leftovers {
                try_delete_file(&leftover);
            }
        }
        try_delete_file(&staging_path(target_path));
    }
    let _ = fs::remove_dir_all(update_root());
    let _ = fs::remove_dir_all(driver_update_root());
}

// ---------------------------------------------------------------------------------------
// Pure PE / version resource helpers
// ---------------------------------------------------------------------------------------

fn read_u16_le(data: &[u8], offset: usize) -> Option<u16> {
    let bytes = data.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn read_u32_le(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn align4(value: usize) -> usize {
    (value + 3) & !3
}

struct VersionNode<'a> {
    key: String,
    value_type: u16,
    value: &'a [u8],
    children: Vec<VersionNode<'a>>,
}

fn parse_version_node<'a>(
    data: &'a [u8],
    offset: usize,
    limit: usize,
    depth: usize,
) -> Option<VersionNode<'a>> {
    if depth > 8 || limit > data.len() || offset.checked_add(6)? > limit {
        return None;
    }
    let block_length = read_u16_le(data, offset)? as usize;
    let value_length = read_u16_le(data, offset + 2)? as usize;
    let value_type = read_u16_le(data, offset + 4)?;
    if block_length < 6 || offset.checked_add(block_length)? > limit {
        return None;
    }
    let block_end = offset + block_length;

    let mut key_units = Vec::new();
    let mut position = offset + 6;
    loop {
        if position + 2 > block_end {
            return None;
        }
        let unit = read_u16_le(data, position)?;
        position += 2;
        if unit == 0 {
            break;
        }
        key_units.push(unit);
        if key_units.len() > 512 {
            return None;
        }
    }
    let key = String::from_utf16_lossy(&key_units);
    let value_offset = align4(position);
    let value_bytes = if value_type == 1 {
        value_length.checked_mul(2)?
    } else {
        value_length
    };
    if value_offset.checked_add(value_bytes)? > block_end {
        return None;
    }
    let value = &data[value_offset..value_offset + value_bytes];

    let mut child_position = align4(value_offset + value_bytes);
    let mut children = Vec::new();
    while child_position.checked_add(6)? <= block_end {
        let child_length = read_u16_le(data, child_position)? as usize;
        if child_length == 0 {
            break;
        }
        let child = parse_version_node(data, child_position, block_end, depth + 1)?;
        children.push(child);
        let next = align4(child_position.checked_add(child_length)?);
        if next <= child_position {
            return None;
        }
        child_position = next;
    }

    Some(VersionNode {
        key,
        value_type,
        value,
        children,
    })
}

fn decode_utf16_value(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    let length = units.iter().position(|&unit| unit == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..length])
}

fn find_file_version_string(node: &VersionNode<'_>) -> Option<String> {
    if node.key.eq_ignore_ascii_case("FileVersion") && node.value_type == 1 {
        let text = decode_utf16_value(node.value);
        if !text.trim().is_empty() {
            return Some(text);
        }
    }
    for child in &node.children {
        if let Some(found) = find_file_version_string(child) {
            return Some(found);
        }
    }
    None
}

fn fixed_file_version(node: &VersionNode<'_>) -> Option<Version> {
    if node.value.len() < 52 || read_u32_le(node.value, 0)? != 0xFEEF04BD {
        return None;
    }
    let file_ms = read_u32_le(node.value, 8)?;
    let file_ls = read_u32_le(node.value, 12)?;
    Some(Version {
        major: file_ms >> 16,
        minor: file_ms & 0xFFFF,
        build: file_ls >> 16,
        revision: file_ls & 0xFFFF,
    })
}

/// Parses a `VS_VERSION_INFO` resource buffer (the bytes returned for RT_VERSION).
///
/// The `StringFileInfo\...\FileVersion` string wins when present, matching
/// `FileVersionInfo.FileVersion`; otherwise `VS_FIXEDFILEINFO` is used.
pub fn parse_version_resource(data: &[u8]) -> Option<Version> {
    let root = parse_version_node(data, 0, data.len(), 0)?;
    if !root.key.eq_ignore_ascii_case("VS_VERSION_INFO") {
        return None;
    }
    if let Some(text) = find_file_version_string(&root) {
        if let Some(version) = Version::parse(&text) {
            return Some(version);
        }
    }
    fixed_file_version(&root)
}

fn rva_to_file_offset(
    data: &[u8],
    optional_start: usize,
    size_optional: usize,
    number_of_sections: usize,
    rva: u32,
) -> Option<usize> {
    let section_table = optional_start.checked_add(size_optional)?;
    for index in 0..number_of_sections {
        let section = section_table.checked_add(index.checked_mul(40)?)?;
        if section.checked_add(40)? > data.len() {
            return None;
        }
        let virtual_size = read_u32_le(data, section + 8)?;
        let virtual_address = read_u32_le(data, section + 12)?;
        let raw_size = read_u32_le(data, section + 16)?;
        let raw_pointer = read_u32_le(data, section + 20)?;
        let span = virtual_size.max(raw_size);
        let end = virtual_address.checked_add(span)?;
        if rva >= virtual_address && rva < end {
            let delta = rva - virtual_address;
            if delta >= raw_size {
                return None;
            }
            let offset = (raw_pointer as usize).checked_add(delta as usize)?;
            return (offset <= data.len()).then_some(offset);
        }
    }
    None
}

struct ResourceEntry {
    name_or_id: u32,
    offset_to_data: u32,
}

fn resource_entries(data: &[u8], base: usize, dir_relative: usize) -> Option<Vec<ResourceEntry>> {
    let directory = base.checked_add(dir_relative)?;
    if directory.checked_add(16)? > data.len() {
        return None;
    }
    let named = read_u16_le(data, directory + 12)? as usize;
    let ids = read_u16_le(data, directory + 14)? as usize;
    let count = named.checked_add(ids)?;
    if count > 65536 {
        return None;
    }
    let mut entries = Vec::with_capacity(count);
    for index in 0..count {
        let entry = directory.checked_add(16 + index.checked_mul(8)?)?;
        if entry.checked_add(8)? > data.len() {
            return None;
        }
        entries.push(ResourceEntry {
            name_or_id: read_u32_le(data, entry)?,
            offset_to_data: read_u32_le(data, entry + 4)?,
        });
    }
    Some(entries)
}

fn resource_entry_name(data: &[u8], base: usize, field: u32) -> Option<String> {
    if field & 0x8000_0000 != 0 {
        let relative = (field & 0x7FFF_FFFF) as usize;
        let offset = base.checked_add(relative)?;
        let length = read_u16_le(data, offset)? as usize;
        let bytes = data.get(offset + 2..offset + 2 + length.checked_mul(2)?)?;
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        Some(String::from_utf16_lossy(&units))
    } else if field == 16 {
        Some("VERSION".into())
    } else {
        None
    }
}

/// Parses the PE resource directory in `data` and extracts RT_VERSION. Pure byte slice
/// parser, useful for tests and as a fallback when Win32 version APIs fail.
pub fn parse_pe_file_version_bytes(data: &[u8]) -> Option<Version> {
    if data.len() < 0x40 || data.get(..2)? != b"MZ" {
        return None;
    }
    let pe_offset = read_u32_le(data, 0x3C)? as usize;
    if pe_offset.checked_add(24)? > data.len() || data.get(pe_offset..pe_offset + 4)? != b"PE\0\0" {
        return None;
    }
    let number_of_sections = read_u16_le(data, pe_offset + 6)? as usize;
    let size_optional = read_u16_le(data, pe_offset + 20)? as usize;
    let optional_start = pe_offset.checked_add(24)?;
    let optional_end = optional_start.checked_add(size_optional)?;
    if optional_end > data.len() {
        return None;
    }
    let magic = read_u16_le(data, optional_start)?;
    let (data_directories, number_of_rvas_offset) = match magic {
        0x10B => (optional_start.checked_add(96)?, optional_start.checked_add(92)?),
        0x20B => (
            optional_start.checked_add(112)?,
            optional_start.checked_add(108)?,
        ),
        _ => return None,
    };
    if number_of_rvas_offset.checked_add(4)? > optional_end {
        return None;
    }
    let number_of_rvas = read_u32_le(data, number_of_rvas_offset)?;
    if number_of_rvas < 3 {
        return None;
    }
    let resource_directory = data_directories.checked_add(16)?; // index 2 * 8
    if resource_directory.checked_add(8)? > optional_end {
        return None;
    }
    let resource_rva = read_u32_le(data, resource_directory)?;
    let resource_size = read_u32_le(data, resource_directory + 4)?;
    if resource_rva == 0 || resource_size == 0 {
        return None;
    }
    let base = rva_to_file_offset(data, optional_start, size_optional, number_of_sections, resource_rva)?;

    let root_entries = resource_entries(data, base, 0)?;
    let version_type = root_entries.into_iter().find(|entry| {
        resource_entry_name(data, base, entry.name_or_id)
            .is_some_and(|name| name.eq_ignore_ascii_case("VERSION"))
    })?;
    if version_type.offset_to_data & 0x8000_0000 == 0 {
        return None;
    }
    let name_directory = (version_type.offset_to_data & 0x7FFF_FFFF) as usize;
    let name_entries = resource_entries(data, base, name_directory)?;
    // Prefer the customary name ID 1, otherwise take the first entry.
    let name_entry = name_entries
        .iter()
        .find(|entry| entry.name_or_id == 1)
        .or_else(|| name_entries.first())?;
    if name_entry.offset_to_data & 0x8000_0000 == 0 {
        return None;
    }
    let language_directory = (name_entry.offset_to_data & 0x7FFF_FFFF) as usize;
    let language_entries = resource_entries(data, base, language_directory)?;
    let leaf = language_entries.first()?;
    if leaf.offset_to_data & 0x8000_0000 != 0 {
        return None;
    }
    let data_entry = base.checked_add(leaf.offset_to_data as usize)?;
    if data_entry.checked_add(16)? > data.len() {
        return None;
    }
    let data_rva = read_u32_le(data, data_entry)?;
    let data_size = read_u32_le(data, data_entry + 4)? as usize;
    let data_offset = rva_to_file_offset(
        data,
        optional_start,
        size_optional,
        number_of_sections,
        data_rva,
    )?;
    let resource = data.get(data_offset..data_offset.checked_add(data_size)?)?;
    parse_version_resource(resource)
}

#[cfg(windows)]
fn read_version_resource_win32(path: &Path) -> Option<Vec<u8>> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW};

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let size = unsafe { GetFileVersionInfoSizeW(PCWSTR(wide.as_ptr()), None) };
    if size == 0 {
        return None;
    }
    let mut buffer = vec![0u8; size as usize];
    unsafe {
        GetFileVersionInfoW(
            PCWSTR(wide.as_ptr()),
            None,
            size,
            buffer.as_mut_ptr().cast(),
        )
        .ok()?;
    }
    Some(buffer)
}

/// Reads the executable's FileVersion. On Windows the version resource is loaded through the
/// Win32 API and parsed by the pure helper; other targets fall back to the pure PE parser.
pub fn read_pe_file_version(path: &Path) -> Option<Version> {
    #[cfg(windows)]
    if let Some(resource) = read_version_resource_win32(path) {
        if let Some(version) = parse_version_resource(&resource) {
            return Some(version);
        }
    }
    let bytes = fs::read(path).ok()?;
    parse_pe_file_version_bytes(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SAMPLE_HASH: &str =
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn valid_asset_json() -> Value {
        json!({
            "tag_name": "v2.24.0",
            "draft": false,
            "prerelease": false,
            "html_url": "https://github.com/rd-zzzz/Honor-MagicBook-Helper/releases/tag/v2.24.0",
            "assets": [{
                "name": "HonorMagicBookHelper.exe",
                "browser_download_url": "https://github.com/rd-zzzz/Honor-MagicBook-Helper/releases/download/v2.24.0/HonorMagicBookHelper.exe",
                "size": 2 * 1024 * 1024,
                "digest": format!("sha256:{SAMPLE_HASH}"),
            }]
        })
    }

    #[test]
    fn version_parsing_and_ordering() {
        assert_eq!(Version::parse("v3.3.0"), Some(Version::new(3, 3, 0)));
        assert_eq!(Version::parse("V2.24.0"), Some(Version::new(2, 24, 0)));
        assert_eq!(
            Version::parse(" 3.3.0.7 "),
            Some(Version {
                major: 3,
                minor: 3,
                build: 0,
                revision: 7
            })
        );
        assert_eq!(Version::parse("3.3.0-rc1"), Some(Version::new(3, 3, 0)));
        assert_eq!(Version::parse("3.3.0+build"), Some(Version::new(3, 3, 0)));
        assert_eq!(Version::parse("3.3"), Some(Version::new(3, 3, 0)));
        assert!(Version::parse("3").is_none());
        assert!(Version::parse("v").is_none());
        assert!(Version::parse("3.x.0").is_none());
        assert!(Version::parse("3.3.0.1.2").is_none());
        assert!(Version::new(3, 10, 0) > Version::new(3, 9, 0));
        assert!(Version::new(2, 0, 0) > Version::new(1, 99, 99));
        assert_eq!(Version::new(3, 3, 0).to_string(), "3.3.0");
    }

    #[test]
    fn release_asset_validation_golden_cases() {
        let url = "https://github.com/rd-zzzz/Honor-MagicBook-Helper/releases/download/v2.24.0/HonorMagicBookHelper.exe";
        assert!(is_valid_release_asset(
            Some("v2.24.0"),
            Some("HonorMagicBookHelper.exe"),
            Some(url),
            1024 * 1024,
            Some(SAMPLE_HASH)
        ));
        assert!(!is_valid_release_asset(
            Some("v2.24.0"),
            Some("HonorMagicBookHelper.exe"),
            Some("https://github.com/rd-zzzz/Honor-MagicBook-Helper/releases/download/v1.0.0/HonorMagicBookHelper.exe"),
            1024 * 1024,
            Some(SAMPLE_HASH)
        ));
        assert!(!is_valid_release_asset(
            Some("v2.24.0"),
            Some("HonorMagicBookHelper.exe"),
            Some(url),
            0,
            Some(SAMPLE_HASH)
        ));
        assert!(!is_valid_release_asset(
            Some("v2.24.0"),
            Some("HonorMagicBookHelper.exe"),
            Some(url),
            1024 * 1024,
            None
        ));
        assert!(!is_valid_release_asset(
            Some("v2.24.0/../evil"),
            Some("HonorMagicBookHelper.exe"),
            Some("https://github.com/rd-zzzz/Honor-MagicBook-Helper/releases/download/v2.24.0/../evil/HonorMagicBookHelper.exe"),
            1024 * 1024,
            Some(SAMPLE_HASH)
        ));
        assert!(!is_valid_release_asset(
            Some("v2.24.0"),
            Some("Other.exe"),
            Some(url),
            1024,
            Some(SAMPLE_HASH)
        ));
        assert!(is_valid_sha256_hex(Some(SAMPLE_HASH)));
        assert!(!is_valid_sha256_hex(Some("abc")));
        assert!(!is_valid_sha256_hex(None));
    }

    #[test]
    fn release_response_parsing() {
        let current = Version::new(2, 0, 0);
        let check = parse_release_response(&valid_asset_json(), current);
        assert_eq!(check.latest_version, Some(Version::new(2, 24, 0)));
        let update = check.update.expect("update found");
        assert_eq!(update.version, Version::new(2, 24, 0));
        assert_eq!(update.size, 2 * 1024 * 1024);
        assert_eq!(update.sha256, SAMPLE_HASH);
        assert!(is_release_asset_host(update.download_url.host_str().unwrap()));

        // Same version or newer current version: no update.
        let none = parse_release_response(&valid_asset_json(), Version::new(2, 24, 0));
        assert_eq!(none.latest_version, Some(Version::new(2, 24, 0)));
        assert!(none.update.is_none());

        // Invalid tag.
        let mut invalid_tag = valid_asset_json();
        invalid_tag["tag_name"] = json!("not-a-version");
        let none = parse_release_response(&invalid_tag, current);
        assert!(none.latest_version.is_none() && none.update.is_none());

        // Draft/prerelease suppress the update.
        for key in ["draft", "prerelease"] {
            let mut flagged = valid_asset_json();
            flagged[key] = json!(true);
            let none = parse_release_response(&flagged, current);
            assert!(none.update.is_none());
        }

        // Missing or bad digest is skipped.
        let mut bad = valid_asset_json();
        bad["assets"][0]["digest"] = json!("md5:1234");
        assert!(parse_release_response(&bad, current).update.is_none());

        // Foreign release page falls back to the repository latest page.
        let mut page = valid_asset_json();
        page["html_url"] = json!("https://evil.example/release");
        let check = parse_release_response(&page, current);
        assert_eq!(
            check.update.unwrap().release_page_url.as_str(),
            LATEST_RELEASE_PAGE_URL
        );
        assert!(is_valid_release_page_url(
            &Url::parse("https://github.com/x/y/releases/tag/v1").unwrap()
        ));
        assert!(!is_valid_release_page_url(
            &Url::parse("http://github.com/x").unwrap()
        ));
        assert!(!is_valid_release_page_url(
            &Url::parse("https://evilgithub.com/x").unwrap()
        ));
    }

    #[test]
    fn asset_hosts_require_label_boundary() {
        assert!(is_release_asset_host("github.com"));
        assert!(is_release_asset_host("objects.githubusercontent.com"));
        assert!(is_release_asset_host("release-assets.githubusercontent.com"));
        assert!(!is_release_asset_host("notgithub.com"));
        assert!(!is_release_asset_host("github.com.evil.example"));
    }

    #[test]
    fn rate_limit_classification_golden_cases() {
        assert!(is_rate_limited(403, Some("0")));
        assert!(!is_rate_limited(403, Some("42")));
        assert!(!is_rate_limited(403, None));
        assert!(is_rate_limited(429, None));
        assert!(!is_rate_limited(502, None));
        assert!(!is_rate_limited(200, Some("0")));
    }

    #[test]
    fn backup_restore_and_selection_golden_cases() {
        let target = Path::new(r"C:\Apps\Honor.exe");
        let default_old = Path::new(r"C:\Apps\Honor.exe.3.1.0.old");
        let unique_old = Path::new(r"C:\Apps\Honor.exe.3.1.0-abc.old");

        assert_eq!(
            find_restore_candidate(
                target,
                default_old,
                &|path| path == target || path == default_old,
                &|_| vec![default_old.to_path_buf()]
            ),
            None
        );
        assert_eq!(
            find_restore_candidate(
                target,
                default_old,
                &|path| path == default_old,
                &|_| vec![unique_old.to_path_buf()]
            ),
            Some(default_old.to_path_buf())
        );
        assert_eq!(
            find_restore_candidate(
                target,
                default_old,
                &|path| path == unique_old,
                &|_| vec![unique_old.to_path_buf()]
            ),
            Some(unique_old.to_path_buf())
        );

        let mut deleted = Vec::new();
        let kept_on_missing = select_backup_path(
            target,
            "3.1.0",
            "ff",
            false,
            &mut |path| {
                deleted.push(path.to_path_buf());
                true
            },
            &|path| path == default_old,
        );
        assert!(deleted.is_empty());
        assert_eq!(kept_on_missing, PathBuf::from(r"C:\Apps\Honor.exe.3.1.0-ff.old"));

        deleted.clear();
        let chosen_normal = select_backup_path(
            target,
            "3.1.0",
            "ff",
            true,
            &mut |path| {
                deleted.push(path.to_path_buf());
                true
            },
            &|_| false,
        );
        assert_eq!(deleted, vec![default_old.to_path_buf()]);
        assert_eq!(chosen_normal, default_old);

        let chosen_locked = select_backup_path(
            target,
            "3.1.0",
            "ff",
            true,
            &mut |_| false,
            &|path| path == default_old,
        );
        assert_eq!(chosen_locked, PathBuf::from(r"C:\Apps\Honor.exe.3.1.0-ff.old"));
    }

    #[test]
    fn path_naming_matches_csharp() {
        let target = Path::new(r"C:\Apps\HonorMagicBookHelper.exe");
        assert_eq!(
            backup_path(target, "3.3.0"),
            PathBuf::from(r"C:\Apps\HonorMagicBookHelper.exe.3.3.0.old")
        );
        assert_eq!(
            unique_backup_path(target, "3.3.0", "ff"),
            PathBuf::from(r"C:\Apps\HonorMagicBookHelper.exe.3.3.0-ff.old")
        );
        assert_eq!(
            staging_path(target),
            PathBuf::from(r"C:\Apps\HonorMagicBookHelper.exe.new")
        );
        assert_eq!(
            restart_arguments(4242),
            ["--restart-after".to_string(), "4242".to_string()]
        );
    }

    #[test]
    fn watcher_publish_only_on_changed_version() {
        let update = |version: Version| ApplicationUpdate {
            version,
            download_url: Url::parse("https://github.com/x").unwrap(),
            release_page_url: Url::parse(LATEST_RELEASE_PAGE_URL).unwrap(),
            size: 1,
            sha256: SAMPLE_HASH.into(),
        };
        let mut state = WatcherState::default();
        assert!(state.publish(Some(update(Version::new(3, 3, 1)))));
        assert!(!state.publish(Some(update(Version::new(3, 3, 1)))));
        assert!(state.publish(Some(update(Version::new(3, 3, 2)))));
        assert!(state.publish(None));
        assert!(!state.publish(None));
        assert_eq!(WATCHER_FIRST_DELAY, Duration::from_secs(120));
        assert_eq!(WATCHER_INTERVAL, Duration::from_secs(6 * 60 * 60));
    }

    // Build a minimal PE32 image containing a single RT_VERSION resource plus a
    // VS_VERSION_INFO block. This exercises the pure PE parser end to end.
    fn build_version_resource(file_version: &str) -> Vec<u8> {
        fn put_u16(out: &mut Vec<u8>, value: u16) {
            out.extend_from_slice(&value.to_le_bytes());
        }
        fn put_u32(out: &mut Vec<u8>, value: u32) {
            out.extend_from_slice(&value.to_le_bytes());
        }
        fn utf16z(text: &str) -> Vec<u8> {
            let mut out: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
            out.extend_from_slice(&[0, 0]);
            out
        }
        fn pad4(out: &mut Vec<u8>) {
            while out.len() % 4 != 0 {
                out.push(0);
            }
        }
        fn version_string_block(key: &str, value: &str) -> Vec<u8> {
            let mut out = Vec::new();
            put_u16(&mut out, 0);
            let value_units = value.encode_utf16().count() as u16 + 1;
            put_u16(&mut out, value_units);
            put_u16(&mut out, 1);
            out.extend_from_slice(&utf16z(key));
            pad4(&mut out);
            out.extend_from_slice(&utf16z(value));
            pad4(&mut out);
            let len = out.len() as u16;
            out[0..2].copy_from_slice(&len.to_le_bytes());
            out
        }
        fn version_table_block(key: &str, children: Vec<u8>) -> Vec<u8> {
            let mut out = Vec::new();
            put_u16(&mut out, 0);
            put_u16(&mut out, 0);
            put_u16(&mut out, 1);
            out.extend_from_slice(&utf16z(key));
            pad4(&mut out);
            out.extend_from_slice(&children);
            pad4(&mut out);
            let len = out.len() as u16;
            out[0..2].copy_from_slice(&len.to_le_bytes());
            out
        }
        fn vs_version_info(children: Vec<u8>) -> Vec<u8> {
            let mut out = Vec::new();
            put_u16(&mut out, 0);
            put_u16(&mut out, 52);
            put_u16(&mut out, 0);
            out.extend_from_slice(&utf16z("VS_VERSION_INFO"));
            pad4(&mut out);
            put_u32(&mut out, 0xFEEF04BD);
            put_u32(&mut out, 0x00010000); // struct version
            put_u32(&mut out, 0x00030003); // file version MS: 3.3
            put_u32(&mut out, 0x00000000); // file version LS: 0.0
            for _ in 0..36 {
                out.push(0);
            }
            out.extend_from_slice(&children);
            pad4(&mut out);
            let len = out.len() as u16;
            out[0..2].copy_from_slice(&len.to_le_bytes());
            out
        }

        let string = version_string_block("FileVersion", file_version);
        let table = version_table_block("040904b0", string);
        let string_file_info = version_table_block("StringFileInfo", table);
        vs_version_info(string_file_info)
    }

    fn build_minimal_pe(version_resource: &[u8]) -> Vec<u8> {
        fn put_u16(out: &mut [u8], offset: usize, value: u16) {
            out[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
        }
        fn put_u32(out: &mut [u8], offset: usize, value: u32) {
            out[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }

        let resource_offset = 0x200usize;
        let mut resource = vec![0u8; 0x60];
        // Root directory: one ID (16 = RT_VERSION) entry pointing at subdirectory 0x18.
        put_u16(&mut resource, 12, 0);
        put_u16(&mut resource, 14, 1);
        put_u32(&mut resource, 16, 16);
        put_u32(&mut resource, 20, 0x8000_0000 | 0x18);
        // Name directory: ID 1 -> subdirectory 0x30.
        put_u16(&mut resource, 0x18 + 12, 0);
        put_u16(&mut resource, 0x18 + 14, 1);
        put_u32(&mut resource, 0x18 + 16, 1);
        put_u32(&mut resource, 0x18 + 20, 0x8000_0000 | 0x30);
        // Language directory: ID 0x409 -> data entry 0x48.
        put_u16(&mut resource, 0x30 + 12, 0);
        put_u16(&mut resource, 0x30 + 14, 1);
        put_u32(&mut resource, 0x30 + 16, 0x409);
        put_u32(&mut resource, 0x30 + 20, 0x48);
        // Data entry: data RVA = 0x1000 + 0x60, size = resource length.
        put_u32(&mut resource, 0x48, 0x1000 + 0x60);
        put_u32(&mut resource, 0x4C, version_resource.len() as u32);
        resource.extend_from_slice(version_resource);
        let resource_size = resource.len() as u32;
        while resource.len() < 0x1000 {
            resource.push(0);
        }

        let mut image = vec![0u8; resource_offset];
        image[0..2].copy_from_slice(b"MZ");
        put_u32(&mut image, 0x3C, 0x80);
        let pe = 0x80usize;
        image[pe..pe + 4].copy_from_slice(b"PE\0\0");
        put_u16(&mut image, pe + 6, 1); // NumberOfSections
        put_u16(&mut image, pe + 20, 224); // SizeOfOptionalHeader (PE32)
        let optional = pe + 24;
        put_u16(&mut image, optional, 0x10B);
        put_u32(&mut image, optional + 92, 16); // NumberOfRvaAndSizes
        put_u32(&mut image, optional + 96 + 16, 0x1000);
        put_u32(&mut image, optional + 96 + 20, resource_size);
        let section = optional + 224;
        image[section..section + 5].copy_from_slice(b".rsrc");
        put_u32(&mut image, section + 8, 0x1000); // VirtualSize
        put_u32(&mut image, section + 12, 0x1000); // VirtualAddress
        put_u32(&mut image, section + 16, 0x1000); // SizeOfRawData
        put_u32(&mut image, section + 20, resource_offset as u32);
        image.extend_from_slice(&resource);
        image
    }

    #[test]
    fn version_resource_and_pe_parser() {
        let resource = build_version_resource("3.3.0.0");
        assert_eq!(
            parse_version_resource(&resource),
            Some(Version::new(3, 3, 0))
        );

        let resource_without_strings = {
            // Fixed-info-only variant: rebuild with no StringFileInfo children.
            let mut data = build_version_resource("0.0.0.0");
            // Just verify the fixed fallback with a handcrafted minimal block.
            data.truncate(40 + 52);
            data[0..2].copy_from_slice(&92u16.to_le_bytes());
            data
        };
        // The trimmed buffer keeps the fixed version 3.3 from build_version_resource.
        assert_eq!(
            parse_version_resource(&resource_without_strings),
            Some(Version::new(3, 3, 0))
        );

        let pe = build_minimal_pe(&resource);
        assert_eq!(
            parse_pe_file_version_bytes(&pe),
            Some(Version::new(3, 3, 0))
        );
        let wrong = build_minimal_pe(&build_version_resource("3.4.0.0"));
        assert_eq!(
            parse_pe_file_version_bytes(&wrong),
            Some(Version::new(3, 4, 0))
        );
        assert!(parse_pe_file_version_bytes(b"not a pe").is_none());
        assert!(!file_version_matches(Version::new(3, 4, 0), Version::new(3, 3, 0)));
        assert!(file_version_matches(Version::new(3, 3, 0), Version::new(3, 3, 0)));
    }

    struct TestDir(PathBuf);

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn test_dir(label: &str) -> TestDir {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "honor-net-update-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&path).unwrap();
        TestDir(path)
    }

    #[test]
    fn replace_executable_swaps_files_and_keeps_backup() {
        let temp = test_dir("replace");
        let downloaded = temp.0.join("download.exe");
        let target = temp.0.join("HonorMagicBookHelper.exe");
        let backup = backup_path(&target, "3.3.0");
        fs::write(&downloaded, b"NEW_BUILD").unwrap();
        fs::write(&target, b"OLD_BUILD").unwrap();

        let status = replace_executable(&downloaded, &target, &backup);
        assert!(status.succeeded(), "replace failed: {status:?}");
        assert_eq!(fs::read(&target).unwrap(), b"NEW_BUILD");
        assert_eq!(fs::read(&backup).unwrap(), b"OLD_BUILD");
        assert!(!staging_path(&target).exists());
    }

    #[test]
    fn rename_fallback_restores_target_when_second_move_fails() {
        let temp = test_dir("rename");
        let target = temp.0.join("app.exe");
        let backup = temp.0.join("app.exe.3.3.0.old");
        let staging = temp.0.join("app.exe.new");
        fs::write(&target, b"OLD").unwrap();
        fs::write(&staging, b"NEW").unwrap();
        rename_fallback(&staging, &target, &backup).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"NEW");
        assert_eq!(fs::read(&backup).unwrap(), b"OLD");

        let target2 = temp.0.join("app2.exe");
        let backup2 = temp.0.join("app2.exe.3.3.0.old");
        let missing_staging = temp.0.join("missing.new");
        fs::write(&target2, b"OLD2").unwrap();
        assert!(rename_fallback(&missing_staging, &target2, &backup2).is_err());
        assert_eq!(fs::read(&target2).unwrap(), b"OLD2");
        assert!(!backup2.exists());
    }

    #[test]
    fn rejects_random_bytes_as_pe() {
        assert!(parse_pe_file_version_bytes(&[]).is_none());
        assert!(parse_pe_file_version_bytes(&[b'M', b'Z']).is_none());
        let mut junk = vec![0u8; 512];
        junk[0] = b'M';
        junk[1] = b'Z';
        junk[0x3C..0x40].copy_from_slice(&0x100u32.to_le_bytes());
        assert!(parse_pe_file_version_bytes(&junk).is_none());
    }
}
