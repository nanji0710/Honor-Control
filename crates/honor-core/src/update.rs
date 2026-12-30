//! Pure logic for application updates, system proxy routing, driver catalog checks
//! and driver archive safety limits.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use serde_json::Value;
use thiserror::Error;

use crate::i18n::Locale;
use crate::settings::AppLanguage;

// ---------------------------------------------------------------------------
// Application update constants
// ---------------------------------------------------------------------------

pub const APP_REPOSITORY: &str = "rd-zzzz/Honor-MagicBook-Helper";
pub const APP_ASSET_NAME: &str = "HonorMagicBookHelper.exe";
pub const LATEST_RELEASE_API_URL: &str =
    "https://api.github.com/repos/rd-zzzz/Honor-MagicBook-Helper/releases/latest";
pub const LATEST_RELEASE_PAGE_URL: &str =
    "https://github.com/rd-zzzz/Honor-MagicBook-Helper/releases/latest";
pub const RELEASES_PAGE_URL: &str = "https://github.com/rd-zzzz/Honor-MagicBook-Helper/releases";
pub const RELEASE_ASSET_HOSTS: [&str; 3] = [
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];
pub const UPDATE_RESTART_ARGUMENT: &str = "--restart-after";
pub const UPDATE_BACKUP_SUFFIX: &str = ".old";
pub const UPDATE_TEMP_SUFFIX: &str = ".new";
pub const UPDATE_ASSET_MIN_SIZE_BYTES: u64 = 1024 * 1024;

pub const UPDATE_CHECK_TIMEOUT_MS: u32 = 30_000;
pub const UPDATE_STALL_TIMEOUT_MS: u32 = 60_000;
pub const UPDATE_CONNECT_TIMEOUT_MS: u32 = 120_000;
pub const UPDATE_PROXY_ATTEMPT_TIMEOUT_MS: u32 = 10_000;
pub const UPDATE_PROXY_PROBE_TIMEOUT_MS: u32 = 300;
pub const UPDATE_HTTP_TIMEOUT_MS: u32 = 600_000;
pub const UPDATE_REPLACE_TIMEOUT_MS: u32 = 300_000;

pub const INTERNET_SETTINGS_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";
pub const PROXY_ENABLE_VALUE: &str = "ProxyEnable";
pub const PROXY_SERVER_VALUE: &str = "ProxyServer";
pub const PROXY_OVERRIDE_VALUE: &str = "ProxyOverride";
pub const AUTO_CONFIG_URL_VALUE: &str = "AutoConfigURL";

// ---------------------------------------------------------------------------
// Versions
// ---------------------------------------------------------------------------

/// .NET `System.Version` equivalent: 2-4 non-negative components; undefined
/// build/revision sort below zero, as in `new Version(3, 3) < new Version(3, 3, 0)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AppVersion {
    pub major: u32,
    pub minor: u32,
    pub build: Option<u32>,
    pub revision: Option<u32>,
}

impl AppVersion {
    pub fn new(major: u32, minor: u32, build: Option<u32>, revision: Option<u32>) -> Self {
        Self {
            major,
            minor,
            build,
            revision,
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let parts: Vec<&str> = text.split('.').collect();
        if !(2..=4).contains(&parts.len()) {
            return None;
        }
        let mut values = [0u32; 4];
        for (index, part) in parts.iter().enumerate() {
            if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            let value = part.parse::<u32>().ok()?;
            if value > i32::MAX as u32 {
                return None;
            }
            values[index] = value;
        }
        Some(Self {
            major: values[0],
            minor: values[1],
            build: (parts.len() >= 3).then_some(values[2]),
            revision: (parts.len() >= 4).then_some(values[3]),
        })
    }

    fn component_key(component: Option<u32>) -> i64 {
        component.map(i64::from).unwrap_or(-1)
    }

    /// Three-component identity used when verifying the downloaded file version.
    pub fn same_three_part(self, other: Self) -> bool {
        self.major == other.major && self.minor == other.minor && self.build == other.build
    }
}

impl Ord for AppVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        let pairs = [
            (self.major as i64, other.major as i64),
            (self.minor as i64, other.minor as i64),
            (
                Self::component_key(self.build),
                Self::component_key(other.build),
            ),
            (
                Self::component_key(self.revision),
                Self::component_key(other.revision),
            ),
        ];
        pairs
            .into_iter()
            .find_map(|(left, right)| (left != right).then(|| left.cmp(&right)))
            .unwrap_or(Ordering::Equal)
    }
}

impl PartialOrd for AppVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl std::fmt::Display for AppVersion {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}.{}", self.major, self.minor)?;
        if let Some(build) = self.build {
            write!(formatter, ".{build}")?;
        }
        if let Some(revision) = self.revision {
            write!(formatter, ".{revision}")?;
        }
        Ok(())
    }
}

/// Mirrors `ApplicationUpdateService.TryParseVersion`: trim, strip leading `v`/`V`,
/// cut at the first `-`, `+` or space, then parse.
pub fn parse_release_tag(tag: &str) -> Option<AppVersion> {
    let trimmed = tag.trim().trim_start_matches(['v', 'V']);
    let end = trimmed
        .find(|ch| matches!(ch, '-' | '+' | ' '))
        .unwrap_or(trimmed.len());
    AppVersion::parse(&trimmed[..end])
}

/// Whether `latest` is strictly newer than `current`.
pub fn is_update_available(latest: AppVersion, current: AppVersion) -> bool {
    latest > current
}

/// Checks the downloaded file's version matches the release major/minor/build.
pub fn downloaded_version_matches(downloaded: AppVersion, release: AppVersion) -> bool {
    downloaded.same_three_part(release)
}

// ---------------------------------------------------------------------------
// Release asset validation
// ---------------------------------------------------------------------------

pub fn expected_release_asset_url(tag: &str) -> String {
    format!(
        "https://github.com/{APP_REPOSITORY}/releases/download/{tag}/{APP_ASSET_NAME}"
    )
}

/// Equal to the domain or a subdomain of it (`notgithub.com` and `github.com.evil`
/// are rejected).
pub fn is_host_within(host: &str, domain: &str) -> bool {
    if domain.is_empty() {
        return false;
    }
    host.eq_ignore_ascii_case(domain)
        || (host.len() > domain.len()
            && host.as_bytes()[host.len() - domain.len() - 1] == b'.'
            && host[host.len() - domain.len()..].eq_ignore_ascii_case(domain))
}

pub fn is_release_asset_host(host: &str) -> bool {
    RELEASE_ASSET_HOSTS
        .iter()
        .any(|domain| is_host_within(host, domain))
}

pub fn is_valid_sha256_hex(sha256: Option<&str>) -> bool {
    sha256.is_some_and(|value| {
        value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
    })
}

/// Extracts the hex digest from GitHub's `"sha256:<hex>"` asset digest field.
pub fn parse_sha256_digest(digest: Option<&str>) -> Option<&str> {
    let digest = digest?;
    if digest.len() >= 7 && digest[..7].eq_ignore_ascii_case("sha256:") {
        Some(&digest[7..])
    } else {
        None
    }
}

pub fn is_valid_release_asset(
    tag: Option<&str>,
    asset_name: Option<&str>,
    download_url: Option<&str>,
    size: i64,
    sha256: Option<&str>,
) -> bool {
    let Some(tag) = tag else {
        return false;
    };
    if tag.trim().is_empty()
        || tag.contains(['/', '\\', '?', '#', ' '])
        || tag.contains("..")
    {
        return false;
    }
    if !asset_name.is_some_and(|name| name.eq_ignore_ascii_case(APP_ASSET_NAME)) {
        return false;
    }
    let expected_url = expected_release_asset_url(tag);
    download_url.is_some_and(|url| url.eq_ignore_ascii_case(&expected_url))
        && size > 0
        && is_valid_sha256_hex(sha256)
}

/// Only 403 with `x-ratelimit-remaining: 0` (primary limit) or 429 (secondary limit).
pub fn is_rate_limited(status_code: u16, remaining: Option<&str>) -> bool {
    status_code == 429 || (status_code == 403 && remaining == Some("0"))
}

/// Whether a downloaded file looks like a packaged executable (size >= 1 MiB, MZ header).
pub fn is_plausible_downloaded_exe(length: u64, head: &[u8]) -> bool {
    length >= UPDATE_ASSET_MIN_SIZE_BYTES && head.len() >= 2 && head[0] == b'M' && head[1] == b'Z'
}

/// Picks the installed executable's release page when it is a GitHub HTTPS URL,
/// otherwise falls back to the canonical latest-release page.
pub fn resolve_release_page_url(html_url: Option<&str>) -> String {
    let Some(url) = html_url else {
        return LATEST_RELEASE_PAGE_URL.to_string();
    };
    match parse_url_parts(url) {
        Some(parts) if parts.scheme.eq_ignore_ascii_case("https") && is_host_within(&parts.host, "github.com") => {
            url.to_string()
        }
        _ => LATEST_RELEASE_PAGE_URL.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Backup path helpers
// ---------------------------------------------------------------------------

pub fn find_restore_candidate(
    target_path: &str,
    default_backup_path: &str,
    mut exists: impl FnMut(&str) -> bool,
    backups: &[String],
) -> Option<String> {
    if exists(target_path) {
        return None;
    }
    if exists(default_backup_path) {
        return Some(default_backup_path.to_string());
    }
    backups.iter().find(|path| exists(path)).cloned()
}

pub fn select_backup_path(
    target_path: &str,
    version_text: &str,
    tick_suffix: &str,
    target_exists: bool,
    mut try_delete: impl FnMut(&str) -> bool,
    mut exists: impl FnMut(&str) -> bool,
) -> String {
    let default_backup_path = format!("{target_path}.{version_text}{UPDATE_BACKUP_SUFFIX}");
    if !target_exists {
        return if exists(&default_backup_path) {
            format!("{target_path}.{version_text}-{tick_suffix}{UPDATE_BACKUP_SUFFIX}")
        } else {
            default_backup_path
        };
    }
    let _ = try_delete(&default_backup_path);
    if exists(&default_backup_path) {
        format!("{target_path}.{version_text}-{tick_suffix}{UPDATE_BACKUP_SUFFIX}")
    } else {
        default_backup_path
    }
}

// ---------------------------------------------------------------------------
// System proxy parsing and routing
// ---------------------------------------------------------------------------

/// A `ProxyEnable` registry value: usually DWORD, but hand-edited strings exist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyEnableValue {
    Dword(i64),
    String(String),
    Other,
}

impl ProxyEnableValue {
    pub fn from_dword(value: i64) -> Self {
        Self::Dword(value)
    }

    pub fn from_string(value: &str) -> Self {
        Self::String(value.to_string())
    }

    pub fn is_enabled(&self) -> bool {
        match self {
            Self::Dword(value) => *value != 0,
            Self::String(text) => text
                .trim()
                .parse::<i64>()
                .map(|value| value != 0)
                .unwrap_or(false),
            Self::Other => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetScheme {
    Http,
    Https,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProxyEndpoint {
    pub host: String,
    pub port: u16,
}

impl ProxyEndpoint {
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
        }
    }

    pub fn url_string(&self) -> String {
        if self.host.contains(':') && !self.host.starts_with('[') {
            format!("http://[{}]:{}", self.host, self.port)
        } else {
            format!("http://{}:{}", self.host, self.port)
        }
    }
}

pub fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || matches!(host, "127.0.0.1" | "::1" | "[::1]")
}

/// Any IPv4/IPv6 literal (with optional IPv6 brackets); used for proxy target checks.
pub fn is_ip_literal(host: &str) -> bool {
    let trimmed = host.trim();
    let unbracketed = trimmed
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(trimmed);
    unbracketed.parse::<std::net::IpAddr>().is_ok()
}

/// Only loopback proxies are probed before an update request; remote proxies are tried.
pub fn needs_loopback_probe(proxy: &ProxyEndpoint) -> bool {
    is_loopback_host(&proxy.host)
}

fn has_port(text: &str) -> bool {
    let Some(colon) = text.rfind(':') else {
        return false;
    };
    let before = &text[..colon];
    let colons = text.matches(':').count();
    if before.ends_with(']') || colons == 1 {
        text[colon + 1..].trim().parse::<i32>().is_ok()
    } else {
        false
    }
}

fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && !host
            .chars()
            .any(|ch| ch.is_whitespace() || matches!(ch, '/' | '\\' | '?' | '#' | '@'))
}

/// Normalizes WinINET proxy addresses (`host:port`, `http://host:port/`, `[::1]:port`).
/// SOCKS addresses and unbracketed IPv6 without a port are rejected.
pub fn normalize_proxy_address(address: Option<&str>) -> Option<ProxyEndpoint> {
    let address = address?.trim();
    if address.is_empty() || address.to_ascii_lowercase().starts_with("socks") {
        return None;
    }
    let mut text = match address.find("://") {
        Some(index) => &address[index + 3..],
        None => address,
    };
    text = text.trim_end_matches('/');
    if text.is_empty() {
        return None;
    }

    let owned;
    if !has_port(text) {
        if text.contains(':') && !text.starts_with('[') {
            return None;
        }
        owned = format!("{text}:80");
        text = &owned;
    }

    if let Some(after_bracket) = text.strip_prefix('[') {
        let close = after_bracket.find(']')?;
        let host = &after_bracket[..close];
        let rest = &after_bracket[close + 1..];
        let port_text = rest.strip_prefix(':')?;
        let port = port_text.parse::<u16>().ok()?;
        if port == 0 || host.is_empty() || !host.chars().all(|ch| ch.is_ascii_hexdigit() || matches!(ch, ':' | '.' | '%' | '-')) {
            return None;
        }
        return Some(ProxyEndpoint::new(host.to_ascii_lowercase(), port));
    }

    let colon = text.rfind(':')?;
    let host = &text[..colon];
    let port = text[colon + 1..].parse::<u16>().ok()?;
    if port == 0 || !valid_host(host) {
        return None;
    }
    Some(ProxyEndpoint::new(host.to_ascii_lowercase(), port))
}

/// `ProxyServer` supports `host:port`, scheme-prefixed addresses and `http=...;https=...`.
/// HTTPS goes through the HTTP proxy as a tunnel, so the `https` entry wins there and
/// the `http` entry stands in when only one exists.
pub fn parse_proxy_server(server: Option<&str>, target_scheme: TargetScheme) -> Option<ProxyEndpoint> {
    let server = server?;
    if server.trim().is_empty() {
        return None;
    }
    let mut entries: HashMap<String, String> = HashMap::new();
    for part in server.split(';').map(str::trim).filter(|part| !part.is_empty()) {
        let Some(separator) = part.find('=') else {
            entries.insert("http".to_string(), part.to_string());
            entries.insert("https".to_string(), part.to_string());
            continue;
        };
        if separator == 0 {
            entries.insert("http".to_string(), part.to_string());
            entries.insert("https".to_string(), part.to_string());
            continue;
        }
        let key = part[..separator].trim().to_ascii_lowercase();
        let value = part[separator + 1..].trim().to_string();
        entries.insert(key, value);
    }

    let address = match target_scheme {
        TargetScheme::Https => entries.get("https").or_else(|| entries.get("http")),
        TargetScheme::Http => entries.get("http").or_else(|| entries.get("https")),
    }?;
    normalize_proxy_address(Some(address))
}

/// WinINET `ProxyOverride` matching: `*`, a host/domain pattern, or `<local>`.
pub fn is_proxy_bypassed(overrides: Option<&str>, host: &str) -> bool {
    let Some(overrides) = overrides else {
        return false;
    };
    if overrides.trim().is_empty() {
        return false;
    }
    for part in overrides
        .split([';', ','])
        .map(str::trim)
        .filter(|part| !part.is_empty())
    {
        if part == "*" {
            return true;
        }
        if part.eq_ignore_ascii_case("<local>") {
            if !host.contains('.') || is_loopback_host(host) {
                return true;
            }
            continue;
        }
        let pattern = part.trim_start_matches('*').trim_start_matches('.');
        if pattern.is_empty() {
            continue;
        }
        if host.eq_ignore_ascii_case(pattern)
            || (host.len() > pattern.len()
                && host.as_bytes()[host.len() - pattern.len() - 1] == b'.'
                && host[host.len() - pattern.len()..].eq_ignore_ascii_case(pattern))
        {
            return true;
        }
    }
    false
}

/// The update route also treats a `*` override in the semicolon list as "always direct".
pub fn overrides_force_direct(overrides: Option<&str>) -> bool {
    overrides.is_some_and(|value| {
        value
            .split(';')
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
            .any(|entry| entry == "*")
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemProxyRoute {
    pub proxy: ProxyEndpoint,
    pub overrides: Option<String>,
}

impl SystemProxyRoute {
    /// Builds the route from the four Internet Settings values. PAC scripts and SOCKS
    /// proxies produce `None` so update requests connect directly.
    pub fn from_values(
        auto_config_url: Option<&str>,
        proxy_enable: Option<&ProxyEnableValue>,
        proxy_server: Option<&str>,
        proxy_override: Option<&str>,
        target_scheme: TargetScheme,
    ) -> Option<Self> {
        if auto_config_url.is_some_and(|pac| !pac.trim().is_empty()) {
            return None;
        }
        let enabled = proxy_enable?;
        if !enabled.is_enabled() {
            return None;
        }
        let proxy = parse_proxy_server(proxy_server, target_scheme)?;
        Some(Self {
            proxy,
            overrides: proxy_override.map(str::to_string),
        })
    }

    pub fn is_bypassed(&self, host: &str) -> bool {
        is_proxy_bypassed(self.overrides.as_deref(), host)
    }

    /// Proxy for this host, or `None` when Windows bypasses it (direct connection).
    pub fn proxy_for(&self, host: &str) -> Option<&ProxyEndpoint> {
        if self.is_bypassed(host) {
            None
        } else {
            Some(&self.proxy)
        }
    }
}

/// Decision for the first request: route is only used when it exists, no wildcard
/// override is set, a loopback proxy is confirmed listening, and the host isn't bypassed.
pub fn should_attempt_proxy(
    route: Option<&SystemProxyRoute>,
    host: &str,
    loopback_proxy_listening: bool,
) -> bool {
    let Some(route) = route else {
        return false;
    };
    if overrides_force_direct(route.overrides.as_deref()) {
        return false;
    }
    if needs_loopback_probe(&route.proxy) && !loopback_proxy_listening {
        return false;
    }
    !route.is_bypassed(host)
}

/// Only failures that reached no server trigger a direct retry; HTTP status codes do not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttemptFailure {
    HttpRequest,
    Timeout,
    InvalidData,
    Other,
}

pub fn is_connection_failure(caller_cancelled: bool, failure: AttemptFailure) -> bool {
    !caller_cancelled && matches!(failure, AttemptFailure::HttpRequest | AttemptFailure::Timeout)
}

pub fn should_fallback_to_direct(caller_cancelled: bool, failure: AttemptFailure) -> bool {
    is_connection_failure(caller_cancelled, failure)
}

// ---------------------------------------------------------------------------
// URL helpers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedUrl<'a> {
    pub scheme: &'a str,
    pub authority: &'a str,
    pub host: String,
    pub path: &'a str,
    pub query: Option<&'a str>,
    pub fragment: Option<&'a str>,
}

/// Minimal absolute-URL parser for the HTTP(S) URLs in this module.
pub fn parse_url_parts(url: &str) -> Option<ParsedUrl<'_>> {
    let scheme_end = url.find("://")?;
    let scheme = &url[..scheme_end];
    if scheme.is_empty()
        || !scheme
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.'))
    {
        return None;
    }
    let rest = &url[scheme_end + 3..];
    let authority_end = rest
        .find(['/', '?', '#'])
        .unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let remainder = &rest[authority_end..];
    let fragment_index = remainder.find('#');
    let (before_fragment, fragment) = match fragment_index {
        Some(index) => (&remainder[..index], Some(&remainder[index + 1..])),
        None => (remainder, None),
    };
    let query_index = before_fragment.find('?');
    let (path, query) = match query_index {
        Some(index) => (
            &before_fragment[..index],
            Some(&before_fragment[index + 1..]),
        ),
        None => (before_fragment, None),
    };
    if authority.is_empty() {
        return None;
    }
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(after_bracket) = host_port.strip_prefix('[') {
        let close = after_bracket.find(']')?;
        &after_bracket[..close]
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    if host.is_empty() {
        return None;
    }
    Some(ParsedUrl {
        scheme,
        authority,
        host: host.to_ascii_lowercase(),
        path,
        query,
        fragment,
    })
}

fn path_extension(path: &str) -> &str {
    let segment = path.rsplit(['/', '\\']).next().unwrap_or("");
    match segment.rfind('.') {
        Some(index) => &segment[index..],
        None => "",
    }
}

/// Builds the HTTPS driver package URL: drops any port, and turns a directory URL on
/// `hihonorcloud.com` / `hihonorcdn.com` into `<directory>/full/update.zip`.
pub fn driver_download_url(base_url: &str) -> Option<String> {
    let parsed = parse_url_parts(base_url)?;
    let host_port = parsed.authority.rsplit('@').next().unwrap_or(parsed.authority);
    let host_only = if let Some(after_bracket) = host_port.strip_prefix('[') {
        let close = after_bracket.find(']')?;
        &after_bracket[..close]
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    let host = host_only.to_ascii_lowercase();
    let mut path = parsed.path.to_string();
    if path.is_empty() {
        path.push('/');
    }
    if path_extension(&path).is_empty()
        && (is_host_within(&host, "hihonorcloud.com")
            || is_host_within(&host, "hihonorcdn.com"))
    {
        path = format!("{}/full/update.zip", path.trim_end_matches('/'));
    }
    let mut output = format!("https://{host}{path}");
    if let Some(query) = parsed.query {
        output.push('?');
        output.push_str(query);
    }
    if let Some(fragment) = parsed.fragment {
        output.push('#');
        output.push_str(fragment);
    }
    Some(output)
}

// ---------------------------------------------------------------------------
// Driver catalog helpers
// ---------------------------------------------------------------------------

pub const DRIVER_CHECK_URL: &str =
    "https://update.platform.hihonorcloud.com/hid_and_common/v2/CheckEx.action?latest=true&verType=true&defenceHijack=true";
pub const DRIVER_LAPTOP_PRODUCT_ID: &str = "CMCG10000120";
pub const DRIVER_SUPPORT_REQUEST_CONCURRENCY: u32 = 6;
pub const DRIVER_CONNECT_TIMEOUT_MS: u32 = 15_000;
pub const DRIVER_DOWNLOAD_STALL_TIMEOUT_MS: u32 = 60_000;
pub const OFFICIAL_DRIVER_DOMAINS: [&str; 4] = [
    "honor.com",
    "hihonor.com",
    "hihonorcloud.com",
    "hihonorcdn.com",
];

pub fn is_official_driver_host(host: &str) -> bool {
    OFFICIAL_DRIVER_DOMAINS
        .iter()
        .any(|domain| is_host_within(host, domain))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DriverSupportEndpoint {
    pub url: &'static str,
    pub country_code: &'static str,
    pub language: &'static str,
    pub site_code: &'static str,
    pub minimal_parameters: bool,
}

pub const SUPPORT_CN_ENDPOINT: DriverSupportEndpoint = DriverSupportEndpoint {
    url: "https://selfservice-cn.honor.com/ccpcmd/services/dispatch/secured/CCPC/EN",
    country_code: "CN",
    language: "zh-cn",
    site_code: "zh_CN_X",
    minimal_parameters: false,
};

pub const SUPPORT_GB_ENDPOINT: DriverSupportEndpoint = DriverSupportEndpoint {
    url: "https://selfservice-eu.honor.com/ccpcmd/services/dispatch/secured/CCPC/EN",
    country_code: "GB",
    language: "en",
    site_code: "en_GB_X",
    minimal_parameters: false,
};

pub const SUPPORT_UZ_ENDPOINT: DriverSupportEndpoint = DriverSupportEndpoint {
    url: "https://selfservice-ap.honor.com/ccpcmd/services/dispatch/secured/CCPC/EN",
    country_code: "UZ",
    language: "ru",
    site_code: "ru_UZ_X",
    minimal_parameters: false,
};

/// Regional endpoint order by interface language: Russian keeps English as spare mirror.
pub fn preferred_support_endpoints(locale: Locale) -> [DriverSupportEndpoint; 3] {
    match locale {
        Locale::Ru => [SUPPORT_UZ_ENDPOINT, SUPPORT_GB_ENDPOINT, SUPPORT_CN_ENDPOINT],
        Locale::Zh => [SUPPORT_CN_ENDPOINT, SUPPORT_GB_ENDPOINT, SUPPORT_UZ_ENDPOINT],
        Locale::En => [SUPPORT_GB_ENDPOINT, SUPPORT_CN_ENDPOINT, SUPPORT_UZ_ENDPOINT],
    }
}

pub fn preferred_support_endpoints_for_language(language: AppLanguage) -> [DriverSupportEndpoint; 3] {
    preferred_support_endpoints(Locale::from(language))
}

/// Only the Chinese site lists packages, and it answers a smaller parameter set.
pub fn chinese_package_endpoint() -> DriverSupportEndpoint {
    DriverSupportEndpoint {
        language: "zh-cn",
        site_code: "",
        minimal_parameters: true,
        ..SUPPORT_CN_ENDPOINT
    }
}

fn is_digit_at(bytes: &[u8], index: usize) -> bool {
    index < bytes.len() && bytes[index].is_ascii_digit()
}

/// Extracts all runs of ASCII digits as `int.TryParse` would (overflow becomes 0).
pub fn driver_version_parts(value: &str) -> Vec<i32> {
    let bytes = value.as_bytes();
    let mut parts = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if !bytes[index].is_ascii_digit() {
            index += 1;
            continue;
        }
        let start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        let part = value[start..index].parse::<i32>().unwrap_or(0);
        parts.push(part);
    }
    parts
}

/// Numeric dotted comparison: each digit run is a component, missing components are 0.
/// If neither string has any digits, falls back to case-insensitive string comparison.
pub fn compare_driver_versions(left: &str, right: &str) -> Ordering {
    let a = driver_version_parts(left);
    let b = driver_version_parts(right);
    for index in 0..a.len().max(b.len()) {
        let av = a.get(index).copied().unwrap_or(0);
        let bv = b.get(index).copied().unwrap_or(0);
        if av != bv {
            return av.cmp(&bv);
        }
    }
    if !a.is_empty() && !b.is_empty() {
        Ordering::Equal
    } else {
        left.to_ascii_lowercase().cmp(&right.to_ascii_lowercase())
    }
}

fn is_date_code(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 8
        && bytes.starts_with(b"20")
        && bytes.iter().all(|byte| byte.is_ascii_digit())
}

/// Reports an update only when the offered version can honestly be compared with the
/// installed driver version (same numbering scheme and similar component counts).
pub fn is_comparable_driver_version(available: &str, installed: &str) -> bool {
    if available.trim().is_empty() || installed.trim().is_empty() || installed == "0" {
        return false;
    }
    if is_date_code(available) != is_date_code(installed) {
        return false;
    }
    let available_parts = driver_version_parts(available);
    let installed_parts = driver_version_parts(installed);
    if available_parts.is_empty() || installed_parts.is_empty() {
        return false;
    }
    available_parts.len().abs_diff(installed_parts.len()) <= 1
}

pub fn is_newer_driver_version(available: &str, installed: &str) -> bool {
    is_comparable_driver_version(available, installed)
        && compare_driver_versions(available, installed) == Ordering::Greater
}

/// Takes the most detailed dotted version in a support title (e.g. `10.1.56.27`)
/// rather than the last number, which is usually an OS or revision suffix.
pub fn normalize_support_version(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut best: Option<&str> = None;
    let mut best_dots = 0usize;
    let mut index = 0;
    while index < bytes.len() {
        if !bytes[index].is_ascii_digit() {
            index += 1;
            continue;
        }
        let start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        let mut end = index;
        let mut dots = 0usize;
        loop {
            if end < bytes.len() && bytes[end] == b'.' && is_digit_at(bytes, end + 1) {
                dots += 1;
                end += 1;
                while end < bytes.len() && bytes[end].is_ascii_digit() {
                    end += 1;
                }
            } else {
                break;
            }
        }
        if dots > 0 && dots > best_dots {
            best = Some(&value[start..end]);
            best_dots = dots;
        }
    }
    if let Some(dotted) = best {
        return dotted.to_string();
    }

    let mut last_long: Option<&str> = None;
    let mut index = 0;
    while index < bytes.len() {
        if !bytes[index].is_ascii_digit() {
            index += 1;
            continue;
        }
        let start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        if index - start >= 6 {
            last_long = Some(&value[start..index]);
        }
    }
    match last_long {
        Some(numeric) => numeric.to_string(),
        None => value.trim().to_string(),
    }
}

fn utf16_upper(unit: u16) -> u16 {
    if (u16::from(b'a')..=u16::from(b'z')).contains(&unit) {
        return unit - 32;
    }
    let Some(character) = char::from_u32(unit as u32) else {
        return unit;
    };
    let mut upper = character.to_uppercase();
    let Some(first) = upper.next() else {
        return unit;
    };
    if upper.next().is_some() {
        return unit;
    }
    let mut buffer = [0u16; 2];
    let encoded = first.encode_utf16(&mut buffer);
    if encoded.len() == 1 {
        encoded[0]
    } else {
        unit
    }
}

/// Stable synthetic component id (FNV-style hash of the uppercased title, 1000..=1000999).
pub fn stable_support_component_id(value: &str) -> i32 {
    let mut hash: u32 = 2_166_136_261;
    for unit in value.encode_utf16() {
        let upper = utf16_upper(unit) as u32;
        hash = (hash ^ upper).wrapping_mul(16_777_619);
    }
    1000 + (hash % 1_000_000) as i32
}

/// Language-stable classification of a support catalog entry from its title/category id.
pub fn support_component_id(title: &str, category: &str) -> i32 {
    let title = title.to_ascii_lowercase();
    let has = |needle: &str| title.contains(&needle.to_ascii_lowercase());
    if has("Camera") {
        76
    } else if has("ISST") {
        65
    } else if has("IntelME") {
        2
    } else if has("Monitor") {
        41
    } else if has("MEP") {
        78
    } else if has("SerialIO") {
        4
    } else if has("VHID") {
        88
    } else if has("DPTF") {
        6
    } else if has("PPM") {
        55
    } else if has("TXT") {
        56
    } else if has("NPU") {
        74
    } else if has("NFC") {
        52
    } else if has("iPMT") {
        73
    } else if has("VDisplay") {
        87
    } else if has("WDT") {
        12
    } else {
        match category {
            "631" => 1,
            "633" => 3,
            "634" => 15,
            "635" => 16,
            "637" => 18,
            "639" => 14,
            "6310" => 23,
            _ => 0,
        }
    }
}

fn json_kind_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "Null",
        Value::Bool(_) => "True",
        Value::Number(_) => "Number",
        Value::String(_) => "String",
        Value::Array(_) => "Array",
        Value::Object(_) => "Object",
    }
}

/// Validates the driver platform response envelope: object, string status `"0"`,
/// components array. Returns the components array or the diagnostic reason.
pub fn try_parse_platform_response(root: &Value) -> Result<&Vec<Value>, String> {
    let Some(object) = root.as_object() else {
        return Err(format!("root={}", json_kind_name(root)));
    };
    let Some(status) = object.get("status") else {
        return Err("missing status".to_string());
    };
    if status.as_str() != Some("0") {
        let raw = serde_json::to_string(status).unwrap_or_else(|_| "null".to_string());
        return Err(format!("status={raw}"));
    }
    let Some(components) = object.get("components") else {
        return Err("missing components".to_string());
    };
    match components.as_array() {
        Some(array) => Ok(array),
        None => Err(format!("components={}", json_kind_name(components))),
    }
}

/// Tied top-score support offerings may merge only when they agree on BIOS and all
/// but at most one shared component version.
pub fn has_conflicting_tied_offerings(
    per_offering_versions: &[HashMap<i32, String>],
) -> bool {
    if per_offering_versions.len() <= 1 {
        return false;
    }
    let mut bios_version: Option<&str> = None;
    let mut baseline: HashMap<i32, &str> = HashMap::new();
    let mut conflicted: HashSet<i32> = HashSet::new();
    for offering in per_offering_versions {
        if let Some(bios) = offering.get(&23) {
            match bios_version {
                None => bios_version = Some(bios.as_str()),
                Some(first) if compare_driver_versions(first, bios) != Ordering::Equal => {
                    return true
                }
                _ => {}
            }
        }
        for (id, version) in offering {
            if *id <= 0 || *id == 23 {
                continue;
            }
            match baseline.get(id) {
                None => {
                    baseline.insert(*id, version.as_str());
                }
                Some(first) if compare_driver_versions(first, version) != Ordering::Equal => {
                    conflicted.insert(*id);
                }
                _ => {}
            }
        }
    }
    conflicted.len() > 1
}

pub fn collect_answered_component_ids(sources: &[&[i32]]) -> HashSet<i32> {
    sources.iter().flat_map(|source| source.iter().copied()).collect()
}

/// Catalog-only placeholders without a readable local version (ids <= 0, 87, 88 or
/// version 0/blank) are skipped; returns whether any real component was checked.
pub fn are_all_components_answered(
    components: &[(i32, &str)],
    answered_ids: &HashSet<i32>,
) -> bool {
    let mut saw_any = false;
    for (id, current_version) in components {
        if *id <= 0
            || *id == 87
            || *id == 88
            || current_version.trim().is_empty()
            || *current_version == "0"
        {
            continue;
        }
        saw_any = true;
        if !answered_ids.contains(id) {
            return false;
        }
    }
    saw_any
}

pub fn should_paint_row_as_updated(
    locally_readable: bool,
    update_available: bool,
    component_answered: bool,
    fully_checked: bool,
) -> bool {
    locally_readable && !update_available && (component_answered || fully_checked)
}

/// Row identity diff used by the driver manager to decide whether to rebuild rows.
pub fn have_component_ids_changed(current: &[i32], updated: &[i32]) -> bool {
    current.len() != updated.len()
        || current
            .iter()
            .zip(updated.iter())
            .any(|(left, right)| left != right)
}

// ---------------------------------------------------------------------------
// Driver archive safety
// ---------------------------------------------------------------------------

pub const DEFAULT_MAX_ENTRIES: usize = 20_000;
pub const DEFAULT_MAX_TOTAL_BYTES: u64 = 8 * 1024 * 1024 * 1024;
pub const DEFAULT_MAX_ENTRY_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub const DEFAULT_MAX_ARCHIVES: usize = 128;
pub const MAX_NESTED_ARCHIVE_DEPTH: usize = 4;
pub const UNIX_FILE_TYPE_MASK: u32 = 0xF000;
pub const UNIX_SYMLINK_TYPE: u32 = 0xA000;
pub const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ArchiveError {
    #[error("the driver archive contains too many nested archives")]
    TooManyNestedArchives,
    #[error("the driver archive contains too many files")]
    TooManyFiles,
    #[error("the driver archive is too large to extract")]
    TooLarge,
    #[error("the driver archive contains an unsafe path")]
    UnsafePath,
    #[error("the driver archive contains an unsafe symbolic link")]
    UnsafeSymlink,
    #[error("the driver archive contains an oversized file")]
    OversizedFile,
}

impl ArchiveError {
    pub fn i18n_key(self) -> &'static str {
        match self {
            Self::TooManyNestedArchives => "error.archive.too_many_archives",
            Self::TooManyFiles => "error.archive.too_many_files",
            Self::TooLarge => "error.archive.too_large",
            Self::UnsafePath => "error.archive.unsafe_path",
            Self::UnsafeSymlink => "error.archive.symlink",
            Self::OversizedFile => "error.archive.oversized_file",
        }
    }
}

/// Shared budget across an outer archive and nested archives extracted from it.
#[derive(Debug, Clone)]
pub struct ExtractionBudget {
    max_total_bytes: u64,
    max_entries: usize,
    max_archives: usize,
    total_bytes: u64,
    entries: usize,
    archives: usize,
}

impl Default for ExtractionBudget {
    fn default() -> Self {
        Self::new()
    }
}

impl ExtractionBudget {
    pub fn new() -> Self {
        Self::with_limits(
            DEFAULT_MAX_TOTAL_BYTES,
            DEFAULT_MAX_ENTRIES,
            DEFAULT_MAX_ARCHIVES,
        )
    }

    pub fn with_limits(max_total_bytes: u64, max_entries: usize, max_archives: usize) -> Self {
        Self {
            max_total_bytes,
            max_entries,
            max_archives,
            total_bytes: 0,
            entries: 0,
            archives: 0,
        }
    }

    pub fn total_bytes(&self) -> u64 {
        self.total_bytes
    }

    pub fn entries(&self) -> usize {
        self.entries
    }

    pub fn archives(&self) -> usize {
        self.archives
    }

    pub fn consume_archive(&mut self) -> Result<(), ArchiveError> {
        self.archives += 1;
        if self.archives > self.max_archives {
            Err(ArchiveError::TooManyNestedArchives)
        } else {
            Ok(())
        }
    }

    pub fn consume_entry(&mut self) -> Result<(), ArchiveError> {
        self.entries += 1;
        if self.entries > self.max_entries {
            Err(ArchiveError::TooManyFiles)
        } else {
            Ok(())
        }
    }

    pub fn consume_bytes(&mut self, bytes: u64) -> Result<(), ArchiveError> {
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        if self.total_bytes > self.max_total_bytes {
            Err(ArchiveError::TooLarge)
        } else {
            Ok(())
        }
    }
}

pub fn is_unsafe_entry_attributes(external_attributes: u32) -> bool {
    let unix_mode = (external_attributes >> 16) & UNIX_FILE_TYPE_MASK;
    if unix_mode == UNIX_SYMLINK_TYPE {
        return true;
    }
    (external_attributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

/// Lexically normalizes an archive entry name to a safe relative path using `/`.
/// Rooted paths, drive prefixes, NUL bytes and paths climbing above the root fail.
pub fn sanitize_archive_entry_path(entry_name: &str) -> Result<String, ArchiveError> {
    if entry_name.contains('\0') {
        return Err(ArchiveError::UnsafePath);
    }
    let normalized = entry_name.replace('\\', "/");
    if normalized.starts_with('/') {
        return Err(ArchiveError::UnsafePath);
    }
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(ArchiveError::UnsafePath);
    }
    let mut segments: Vec<&str> = Vec::new();
    for segment in normalized.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment.contains(':') {
            return Err(ArchiveError::UnsafePath);
        }
        if segment == ".." {
            if segments.pop().is_none() {
                return Err(ArchiveError::UnsafePath);
            }
        } else {
            segments.push(segment);
        }
    }
    if segments.is_empty() {
        return Err(ArchiveError::UnsafePath);
    }
    Ok(segments.join("/"))
}

/// Resolves an entry under `root_dir`, returning a forward-slash destination guaranteed
/// to stay inside the root.
pub fn archive_entry_destination(root_dir: &str, entry_name: &str) -> Result<String, ArchiveError> {
    let relative = sanitize_archive_entry_path(entry_name)?;
    let root = root_dir.replace('\\', "/");
    let root_base = root.trim_end_matches('/');
    if root_base.is_empty() {
        if root.starts_with('/') {
            Ok(format!("/{relative}"))
        } else {
            Ok(relative)
        }
    } else {
        Ok(format!("{root_base}/{relative}"))
    }
}

fn lexical_normalize(path: &str) -> Option<String> {
    let normalized = path.replace('\\', "/");
    let (prefix, remainder) = if let Some(rest) = normalized.strip_prefix("//") {
        ("//", rest)
    } else if let Some(rest) = normalized.strip_prefix('/') {
        ("/", rest)
    } else if normalized.len() >= 2
        && normalized.as_bytes()[0].is_ascii_alphabetic()
        && normalized.as_bytes()[1] == b':'
    {
        let rest = &normalized[2..];
        let rest = rest.strip_prefix('/').unwrap_or(rest);
        (&normalized[..2], rest)
    } else {
        ("", normalized.as_str())
    };
    let mut segments: Vec<&str> = Vec::new();
    for segment in remainder.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            segments.pop()?;
        } else {
            segments.push(segment);
        }
    }
    Some(format!("{prefix}{}", segments.join("/")))
}

/// True when `path` is `root_dir` itself or lies below it (case-insensitive on Windows).
pub fn is_within_directory(root_dir: &str, path: &str) -> bool {
    let (Some(root), Some(target)) = (lexical_normalize(root_dir), lexical_normalize(path)) else {
        return false;
    };
    if root.eq_ignore_ascii_case(&target) {
        return true;
    }
    let root_prefix = if root.ends_with('/') {
        root
    } else {
        format!("{root}/")
    };
    target.len() > root_prefix.len()
        && target.as_bytes()[..root_prefix.len()]
            .iter()
            .zip(root_prefix.as_bytes())
            .all(|(left, right)| left.eq_ignore_ascii_case(right))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArchiveEntryCheck<'a> {
    pub external_attributes: u32,
    pub length: i64,
    pub full_name: &'a str,
}

/// Validates one archive entry: no symlink/reparse attributes, bounded length and a
/// destination inside `root_dir`.
pub fn validate_archive_entry(
    entry: ArchiveEntryCheck<'_>,
    root_dir: &str,
    max_entry_bytes: u64,
) -> Result<String, ArchiveError> {
    if is_unsafe_entry_attributes(entry.external_attributes) {
        return Err(ArchiveError::UnsafeSymlink);
    }
    if entry.length < 0 || entry.length as u64 > max_entry_bytes {
        return Err(ArchiveError::OversizedFile);
    }
    let destination = archive_entry_destination(root_dir, entry.full_name)?;
    if !is_within_directory(root_dir, &destination) {
        return Err(ArchiveError::UnsafePath);
    }
    Ok(destination)
}

pub fn validate_archive_entry_default(
    entry: ArchiveEntryCheck<'_>,
    root_dir: &str,
) -> Result<String, ArchiveError> {
    validate_archive_entry(entry, root_dir, DEFAULT_MAX_ENTRY_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn release_tag_version_parse_and_compare() {
        assert_eq!(parse_release_tag("v2.24.0"), Some(AppVersion::new(2, 24, Some(0), None)));
        assert_eq!(parse_release_tag(" V2.24.0-rc1 "), Some(AppVersion::new(2, 24, Some(0), None)));
        assert_eq!(parse_release_tag("v3.3"), Some(AppVersion::new(3, 3, None, None)));
        assert_eq!(parse_release_tag("3.3.0.0+meta"), Some(AppVersion::new(3, 3, Some(0), Some(0))));
        assert_eq!(parse_release_tag("v3.3.0 "), Some(AppVersion::new(3, 3, Some(0), None)));
        assert_eq!(parse_release_tag("v"), None);
        assert_eq!(parse_release_tag("1"), None);
        assert_eq!(parse_release_tag("1.2.3.4.5"), None);
        assert_eq!(parse_release_tag("1.-2"), None);
        assert_eq!(parse_release_tag("1.2.x"), None);
        assert_eq!(parse_release_tag("v1.2.3.4.5.6"), None);
        assert_eq!(AppVersion::parse("1.2.3.2147483648"), None);

        let current = AppVersion::new(3, 3, Some(0), Some(0));
        assert!(!is_update_available(current, current));
        assert!(is_update_available(AppVersion::new(3, 4, Some(0), Some(0)), current));
        assert!(!is_update_available(AppVersion::new(3, 2, Some(99), None), current));
        assert!(AppVersion::new(3, 3, Some(0), Some(0)) > AppVersion::new(3, 3, None, None));
        assert_eq!(AppVersion::new(1, 2, Some(3), None).to_string(), "1.2.3");
        assert_eq!(AppVersion::new(1, 2, Some(3), Some(4)).to_string(), "1.2.3.4");
        assert!(downloaded_version_matches(
            AppVersion::new(3, 3, Some(0), Some(5)),
            AppVersion::new(3, 3, Some(0), Some(0))
        ));
        assert!(!downloaded_version_matches(
            AppVersion::new(3, 3, None, None),
            AppVersion::new(3, 3, Some(0), Some(0))
        ));
        assert!(!downloaded_version_matches(
            AppVersion::new(3, 4, Some(0), None),
            AppVersion::new(3, 3, Some(0), None)
        ));
    }

    #[test]
    fn release_asset_validation() {
        let hash = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let url = "https://github.com/rd-zzzz/Honor-MagicBook-Helper/releases/download/v2.24.0/HonorMagicBookHelper.exe";
        assert!(is_valid_release_asset(
            Some("v2.24.0"),
            Some("HonorMagicBookHelper.exe"),
            Some(url),
            1024 * 1024,
            Some(hash)
        ));
        assert!(is_valid_release_asset(
            Some("v2.24.0"),
            Some("honormagicbookhelper.EXE"),
            Some(&url.to_ascii_uppercase()),
            1,
            Some(&hash.to_ascii_uppercase())
        ));
        let wrong_tag_url = "https://github.com/rd-zzzz/Honor-MagicBook-Helper/releases/download/v1.0.0/HonorMagicBookHelper.exe";
        assert!(!is_valid_release_asset(
            Some("v2.24.0"),
            Some("HonorMagicBookHelper.exe"),
            Some(wrong_tag_url),
            1024 * 1024,
            Some(hash)
        ));
        assert!(!is_valid_release_asset(
            Some("v2.24.0"),
            Some("HonorMagicBookHelper.exe"),
            Some(url),
            0,
            Some(hash)
        ));
        assert!(!is_valid_release_asset(
            Some("v2.24.0"),
            Some("HonorMagicBookHelper.exe"),
            Some(url),
            1024,
            None
        ));
        assert!(!is_valid_release_asset(
            Some("v2.24.0/../evil"),
            Some("HonorMagicBookHelper.exe"),
            Some(url),
            1024,
            Some(hash)
        ));
        assert!(!is_valid_release_asset(
            Some(""),
            Some("HonorMagicBookHelper.exe"),
            Some(url),
            1024,
            Some(hash)
        ));
        assert!(!is_valid_release_asset(
            Some("v2.24.0"),
            Some("other.exe"),
            Some(url),
            1024,
            Some(hash)
        ));
        assert!(!is_valid_release_asset(
            Some("v2.24.0"),
            Some("HonorMagicBookHelper.exe"),
            Some(url),
            1024,
            Some("abcd")
        ));
        assert_eq!(parse_sha256_digest(Some(&format!("sha256:{hash}"))), Some(hash));
        assert_eq!(parse_sha256_digest(Some("SHA256:abc")), Some("abc"));
        assert_eq!(parse_sha256_digest(Some("md5:abc")), None);
        assert_eq!(parse_sha256_digest(None), None);

        assert_eq!(expected_release_asset_url("v2.24.0"), url);
        assert!(is_host_within("github.com", "github.com"));
        assert!(is_host_within("objects.githubusercontent.com", "githubusercontent.com"));
        assert!(!is_host_within("notgithub.com", "github.com"));
        assert!(!is_host_within("github.com.evil.example", "github.com"));
        assert!(is_release_asset_host("github.com"));
        assert!(is_release_asset_host("release-assets.githubusercontent.com"));
        assert!(!is_release_asset_host("evil.example"));
        assert_eq!(
            resolve_release_page_url(Some("https://github.com/rd-zzzz/Honor-MagicBook-Helper/releases/tag/v3")),
            "https://github.com/rd-zzzz/Honor-MagicBook-Helper/releases/tag/v3"
        );
        assert_eq!(resolve_release_page_url(Some("http://github.com/x")), LATEST_RELEASE_PAGE_URL);
        assert_eq!(resolve_release_page_url(Some("https://evil.example/x")), LATEST_RELEASE_PAGE_URL);
        assert_eq!(resolve_release_page_url(None), LATEST_RELEASE_PAGE_URL);
    }

    #[test]
    fn rate_limit_and_download_plausibility() {
        assert!(is_rate_limited(403, Some("0")));
        assert!(!is_rate_limited(403, Some("42")));
        assert!(!is_rate_limited(403, None));
        assert!(is_rate_limited(429, None));
        assert!(!is_rate_limited(502, None));
        assert!(!is_rate_limited(200, Some("0")));

        assert!(is_plausible_downloaded_exe(1024 * 1024, b"MZ...."));
        assert!(!is_plausible_downloaded_exe(1024 * 1024 - 1, b"MZ"));
        assert!(!is_plausible_downloaded_exe(2 * 1024 * 1024, b"ZM"));
        assert!(!is_plausible_downloaded_exe(2 * 1024 * 1024, b"M"));
    }

    #[test]
    fn backup_path_helpers() {
        let target = r"C:\Apps\Honor.exe";
        let default_backup = r"C:\Apps\Honor.exe.3.1.0.old";

        let backup_present = std::cell::Cell::new(true);
        let chosen = select_backup_path(
            target,
            "3.1.0",
            "ff",
            true,
            |_| {
                backup_present.set(false);
                true
            },
            |path| path == default_backup && backup_present.get(),
        );
        assert_eq!(chosen, default_backup);

        let locked = select_backup_path(
            target,
            "3.1.0",
            "ff",
            true,
            |_| false,
            |path| path == default_backup,
        );
        assert_eq!(locked, r"C:\Apps\Honor.exe.3.1.0-ff.old");

        let missing_target = select_backup_path(
            target,
            "3.1.0",
            "ff",
            false,
            |_| panic!("must not delete when target is missing"),
            |path| path == default_backup,
        );
        assert_eq!(missing_target, r"C:\Apps\Honor.exe.3.1.0-ff.old");

        let missing_free = select_backup_path(
            target,
            "3.1.0",
            "ff",
            false,
            |_| true,
            |_| false,
        );
        assert_eq!(missing_free, default_backup);

        let candidate = find_restore_candidate(
            target,
            default_backup,
            |path| path == r"C:\Apps\Honor.exe.2.9.0.old",
            &[r"C:\Apps\Honor.exe.2.9.0.old".to_string()],
        );
        assert_eq!(candidate, Some(r"C:\Apps\Honor.exe.2.9.0.old".to_string()));
        assert_eq!(
            find_restore_candidate(target, default_backup, |path| path == target, &[]),
            None
        );
        assert_eq!(
            find_restore_candidate(target, default_backup, |_| false, &[]),
            None
        );
    }

    #[test]
    fn proxy_enable_and_address_parsing() {
        assert!(ProxyEnableValue::Dword(1).is_enabled());
        assert!(!ProxyEnableValue::Dword(0).is_enabled());
        assert!(ProxyEnableValue::String("1".into()).is_enabled());
        assert!(ProxyEnableValue::String(" 2 ".into()).is_enabled());
        assert!(!ProxyEnableValue::String("0".into()).is_enabled());
        assert!(!ProxyEnableValue::String("yes".into()).is_enabled());
        assert!(!ProxyEnableValue::Other.is_enabled());

        assert_eq!(
            normalize_proxy_address(Some("127.0.0.1:7890")),
            Some(ProxyEndpoint::new("127.0.0.1", 7890))
        );
        assert_eq!(
            normalize_proxy_address(Some("http://127.0.0.1:7890/")),
            Some(ProxyEndpoint::new("127.0.0.1", 7890))
        );
        assert_eq!(
            normalize_proxy_address(Some("PROXY.LOCAL")),
            Some(ProxyEndpoint::new("proxy.local", 80))
        );
        assert_eq!(
            normalize_proxy_address(Some("[::1]:7890")),
            Some(ProxyEndpoint::new("::1", 7890))
        );
        assert_eq!(
            normalize_proxy_address(Some("[::1]")),
            Some(ProxyEndpoint::new("::1", 80))
        );
        assert_eq!(normalize_proxy_address(Some("::1")), None);
        assert_eq!(normalize_proxy_address(Some("socks=127.0.0.1:7891")), None);
        assert_eq!(normalize_proxy_address(Some("socks5://127.0.0.1:7891")), None);
        assert_eq!(normalize_proxy_address(None), None);
        assert_eq!(normalize_proxy_address(Some("  ")), None);
        assert_eq!(normalize_proxy_address(Some("proxy.local:abc")), None);
        assert_eq!(normalize_proxy_address(Some("proxy.local:0")), None);
        assert_eq!(normalize_proxy_address(Some("bad host:80")), None);
    }

    #[test]
    fn proxy_server_and_bypass_rules() {
        assert_eq!(
            parse_proxy_server(Some("127.0.0.1:7890"), TargetScheme::Https),
            Some(ProxyEndpoint::new("127.0.0.1", 7890))
        );
        assert_eq!(
            parse_proxy_server(Some("http://127.0.0.1:7890/"), TargetScheme::Http),
            Some(ProxyEndpoint::new("127.0.0.1", 7890))
        );
        let split = "http=127.0.0.1:7890;https=127.0.0.1:7891";
        assert_eq!(
            parse_proxy_server(Some(split), TargetScheme::Https),
            Some(ProxyEndpoint::new("127.0.0.1", 7891))
        );
        assert_eq!(
            parse_proxy_server(Some(split), TargetScheme::Http),
            Some(ProxyEndpoint::new("127.0.0.1", 7890))
        );
        assert_eq!(
            parse_proxy_server(Some("http=127.0.0.1:7890"), TargetScheme::Https),
            Some(ProxyEndpoint::new("127.0.0.1", 7890))
        );
        assert_eq!(
            parse_proxy_server(Some("HTTPS = 127.0.0.1:7891"), TargetScheme::Http),
            Some(ProxyEndpoint::new("127.0.0.1", 7891))
        );
        assert_eq!(parse_proxy_server(Some("[::1]:7890"), TargetScheme::Https), Some(ProxyEndpoint::new("::1", 7890)));
        assert_eq!(
            parse_proxy_server(Some("proxy.local"), TargetScheme::Https),
            Some(ProxyEndpoint::new("proxy.local", 80))
        );
        assert_eq!(parse_proxy_server(Some("socks=127.0.0.1:7891"), TargetScheme::Https), None);
        assert_eq!(parse_proxy_server(Some("::1"), TargetScheme::Https), None);
        assert_eq!(parse_proxy_server(None, TargetScheme::Https), None);

        assert!(is_proxy_bypassed(Some("*"), "github.com"));
        assert!(is_proxy_bypassed(Some("github.com"), "github.com"));
        assert!(is_proxy_bypassed(Some("*.github.com"), "github.com"));
        assert!(is_proxy_bypassed(Some(".github.com"), "api.github.com"));
        assert!(!is_proxy_bypassed(Some("example.com"), "github.com"));
        assert!(!is_proxy_bypassed(Some("github.com"), "notgithub.com"));
        assert!(!is_proxy_bypassed(None, "github.com"));
        assert!(is_proxy_bypassed(Some("localhost;example.com"), "localhost"));
        assert!(is_proxy_bypassed(Some("<local>"), "intranet"));
        assert!(is_proxy_bypassed(Some("<local>"), "localhost"));
        assert!(!is_proxy_bypassed(Some("<local>"), "github.com"));
        assert!(overrides_force_direct(Some("a; * ;b")));
        assert!(!overrides_force_direct(Some("a,b")));
        assert!(!overrides_force_direct(None));
    }

    #[test]
    fn proxy_route_and_fallback_decisions() {
        let route = SystemProxyRoute::from_values(
            None,
            Some(&ProxyEnableValue::Dword(1)),
            Some("127.0.0.1:7890"),
            Some("github.com"),
            TargetScheme::Https,
        )
        .unwrap();
        assert!(route.is_bypassed("github.com"));
        assert_eq!(route.proxy_for("github.com"), None);
        assert_eq!(
            route.proxy_for("release-assets.githubusercontent.com"),
            Some(&ProxyEndpoint::new("127.0.0.1", 7890))
        );
        assert_eq!(route.proxy.url_string(), "http://127.0.0.1:7890");

        assert!(SystemProxyRoute::from_values(
            Some("http://pac.example/proxy.pac"),
            Some(&ProxyEnableValue::Dword(1)),
            Some("127.0.0.1:7890"),
            None,
            TargetScheme::Https
        )
        .is_none());
        assert!(SystemProxyRoute::from_values(
            None,
            Some(&ProxyEnableValue::Dword(0)),
            Some("127.0.0.1:7890"),
            None,
            TargetScheme::Https
        )
        .is_none());
        assert!(SystemProxyRoute::from_values(
            None,
            None,
            Some("127.0.0.1:7890"),
            None,
            TargetScheme::Https
        )
        .is_none());

        assert!(!should_attempt_proxy(None, "github.com", true));
        assert!(should_attempt_proxy(Some(&route), "api.example.com", true));
        assert!(!should_attempt_proxy(Some(&route), "api.example.com", false));
        assert!(!should_attempt_proxy(Some(&route), "github.com", true));
        assert!(!should_attempt_proxy(Some(&route), "api.github.com", true));
        let wildcard = SystemProxyRoute::from_values(
            None,
            Some(&ProxyEnableValue::Dword(1)),
            Some("127.0.0.1:7890"),
            Some("*"),
            TargetScheme::Https,
        )
        .unwrap();
        assert!(!should_attempt_proxy(Some(&wildcard), "api.github.com", true));
        let remote = SystemProxyRoute::from_values(
            None,
            Some(&ProxyEnableValue::Dword(1)),
            Some("proxy.example:3128"),
            None,
            TargetScheme::Https,
        )
        .unwrap();
        assert!(should_attempt_proxy(Some(&remote), "api.github.com", false));

        assert!(is_loopback_host("localhost"));
        assert!(is_loopback_host("LOCALHOST"));
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("::1"));
        assert!(is_loopback_host("[::1]"));
        assert!(!is_loopback_host("127.0.0.2"));
        assert!(is_ip_literal("127.0.0.1"));
        assert!(is_ip_literal("::1"));
        assert!(is_ip_literal("[2001:db8::1]"));
        assert!(!is_ip_literal("github.com"));
        assert!(needs_loopback_probe(&ProxyEndpoint::new("127.0.0.1", 7890)));
        assert!(!needs_loopback_probe(&ProxyEndpoint::new("proxy.example", 3128)));

        assert!(is_connection_failure(false, AttemptFailure::HttpRequest));
        assert!(is_connection_failure(false, AttemptFailure::Timeout));
        assert!(!is_connection_failure(true, AttemptFailure::HttpRequest));
        assert!(!is_connection_failure(true, AttemptFailure::Timeout));
        assert!(!is_connection_failure(false, AttemptFailure::InvalidData));
        assert!(!should_fallback_to_direct(false, AttemptFailure::Other));
    }

    #[test]
    fn driver_hosts_versions_and_endpoints() {
        assert!(is_official_driver_host("honor.com"));
        assert!(is_official_driver_host("update.platform.hihonorcloud.com"));
        assert!(is_official_driver_host("update.hihonorcdn.com"));
        assert!(!is_official_driver_host("notahonor.com"));
        assert!(!is_official_driver_host("hihonor.com.evil.example"));

        assert_eq!(
            driver_download_url("https://update.hihonorcloud.com/TDS/data/files/1/f1/"),
            Some("https://update.hihonorcloud.com/TDS/data/files/1/f1/full/update.zip".to_string())
        );
        assert_eq!(
            driver_download_url("http://update.hihonorcdn.com/TDS/data/files/1/f1?token=abc"),
            Some("https://update.hihonorcdn.com/TDS/data/files/1/f1/full/update.zip?token=abc".to_string())
        );
        assert_eq!(
            driver_download_url("https://download.honor.com/pkg.exe"),
            Some("https://download.honor.com/pkg.exe".to_string())
        );
        assert_eq!(
            driver_download_url("https://download.honor.com:8443/dir/"),
            Some("https://download.honor.com/dir/".to_string())
        );
        assert_eq!(
            driver_download_url("https://update.hihonorcloud.com/"),
            Some("https://update.hihonorcloud.com/full/update.zip".to_string())
        );
        assert_eq!(driver_download_url("not a url"), None);

        assert_eq!(compare_driver_versions("2.1.0.5", "2.1.0.10"), Ordering::Less);
        assert_eq!(compare_driver_versions("1.12", "1.9"), Ordering::Greater);
        assert_eq!(compare_driver_versions("1.0", "1.0.0"), Ordering::Equal);
        assert_eq!(compare_driver_versions("BIOS", "bios"), Ordering::Equal);
        assert_eq!(compare_driver_versions("abc", "abd"), Ordering::Less);

        assert!(is_comparable_driver_version("10.18.26100.3", "10.18.26100.1"));
        assert!(!is_comparable_driver_version("20260619", "10.18.26100.3"));
        assert!(!is_comparable_driver_version("2.5", "10.1.19627.8492"));
        assert!(!is_comparable_driver_version("1.0", "0"));
        assert!(!is_comparable_driver_version("", "1.0"));
        assert!(is_newer_driver_version("10.18.26100.3", "10.18.26100.1"));
        assert!(!is_newer_driver_version("10.18.26100.1", "10.18.26100.3"));

        assert_eq!(normalize_support_version("Chipset 10.1.56.27 for Win11 23.2"), "10.1.56.27");
        assert_eq!(normalize_support_version("Audio 1234567"), "1234567");
        assert_eq!(normalize_support_version("  plain  "), "plain");

        assert_eq!(
            preferred_support_endpoints(Locale::Ru),
            [SUPPORT_UZ_ENDPOINT, SUPPORT_GB_ENDPOINT, SUPPORT_CN_ENDPOINT]
        );
        assert_eq!(
            preferred_support_endpoints(Locale::Zh),
            [SUPPORT_CN_ENDPOINT, SUPPORT_GB_ENDPOINT, SUPPORT_UZ_ENDPOINT]
        );
        assert_eq!(
            preferred_support_endpoints(Locale::En),
            [SUPPORT_GB_ENDPOINT, SUPPORT_CN_ENDPOINT, SUPPORT_UZ_ENDPOINT]
        );
        let chinese_packages = chinese_package_endpoint();
        assert_eq!(chinese_packages.url, SUPPORT_CN_ENDPOINT.url);
        assert_eq!(chinese_packages.language, "zh-cn");
        assert_eq!(chinese_packages.site_code, "");
        assert!(chinese_packages.minimal_parameters);

        assert_eq!(stable_support_component_id("abc"), 1000 + ({
            let mut hash: u32 = 2166136261;
            for unit in "ABC".encode_utf16() {
                hash = (hash ^ unit as u32).wrapping_mul(16777619);
            }
            hash % 1_000_000
        }) as i32);
        assert!((1000..1_001_000).contains(&stable_support_component_id("some title")));
        assert_eq!(support_component_id("Honor Camera Driver", "1"), 76);
        assert_eq!(support_component_id("Intel SerialIO", "999"), 4);
        assert_eq!(support_component_id("Intel iPMT", "999"), 73);
        assert_eq!(support_component_id("BIOS update", "6310"), 23);
        assert_eq!(support_component_id("Wireless LAN", "635"), 16);
        assert_eq!(support_component_id("Unknown", "999"), 0);
    }

    #[test]
    fn platform_response_and_offering_rules() {
        assert!(try_parse_platform_response(&json!({"status": "0", "components": []})).is_ok());
        for bad in [
            json!([]),
            json!({"components": []}),
            json!({"status": "1", "components": []}),
            json!({"status": 0, "components": []}),
            json!({"status": null, "components": []}),
            json!({"status": "0"}),
            json!({"status": "0", "components": null}),
            json!({"status": "0", "components": {}}),
        ] {
            let reason = try_parse_platform_response(&bad).unwrap_err();
            assert!(!reason.is_empty());
        }

        let mut offer_a = HashMap::new();
        offer_a.insert(23, "1.12".to_string());
        offer_a.insert(10, "2.0.1".to_string());
        let offer_b = offer_a.clone();
        assert!(!has_conflicting_tied_offerings(&[offer_a.clone()]));
        assert!(!has_conflicting_tied_offerings(&[offer_a.clone(), offer_b]));

        let mut offer_c = offer_a.clone();
        offer_c.insert(23, "1.10".to_string());
        assert!(has_conflicting_tied_offerings(&[offer_a.clone(), offer_c]));

        let mut offer_d = offer_a.clone();
        offer_d.insert(10, "1.0".to_string());
        let mut offer_e = offer_a.clone();
        offer_e.insert(10, "3.0".to_string());
        offer_e.insert(41, "5.0".to_string());
        offer_e.insert(4, "6.0".to_string());
        // One shared component differs: still safe to merge.
        assert!(!has_conflicting_tied_offerings(&[
            offer_a.clone(),
            offer_d,
            offer_e
        ]));

        // Multiple shared components differ: conflicting.
        let mut offer_g = offer_a.clone();
        offer_g.insert(41, "2.0".to_string());
        let mut offer_h = offer_g.clone();
        offer_h.insert(10, "3.0".to_string());
        offer_h.insert(41, "5.0".to_string());
        assert!(has_conflicting_tied_offerings(&[offer_g.clone(), offer_h]));
        let mut offer_i = offer_g.clone();
        offer_i.insert(41, "5.0".to_string());
        assert!(!has_conflicting_tied_offerings(&[offer_g, offer_i]));

        let answered = collect_answered_component_ids(&[&[10], &[23, 10]]);
        assert_eq!(answered.len(), 2);
        let components = [(23, "1.0"), (10, "2.0")];
        assert!(!are_all_components_answered(&components, &collect_answered_component_ids(&[&[10]])));
        assert!(are_all_components_answered(&components, &answered));
        assert!(!are_all_components_answered(&[(0, "1.0"), (87, "1.0")], &answered));
        assert!(!are_all_components_answered(&[(23, "0")], &answered));
        assert!(!are_all_components_answered(&[(23, "")], &answered));

        assert!(!should_paint_row_as_updated(true, false, false, false));
        assert!(should_paint_row_as_updated(true, false, true, false));
        assert!(should_paint_row_as_updated(true, false, false, true));
        assert!(!should_paint_row_as_updated(false, false, true, true));
        assert!(!should_paint_row_as_updated(true, true, true, true));

        assert!(!have_component_ids_changed(&[1, 2], &[1, 2]));
        assert!(have_component_ids_changed(&[1, 2], &[1, 3]));
        assert!(have_component_ids_changed(&[1, 2], &[1, 2, 3]));
        assert!(have_component_ids_changed(&[1, 2], &[2, 1]));
    }

    #[test]
    fn archive_path_safety_and_budget() {
        assert!(!is_unsafe_entry_attributes(0));
        assert!(!is_unsafe_entry_attributes(0x81A4 << 16));
        assert!(is_unsafe_entry_attributes((UNIX_SYMLINK_TYPE << 16) | 0x20));
        assert!(is_unsafe_entry_attributes(FILE_ATTRIBUTE_REPARSE_POINT));

        assert_eq!(
            sanitize_archive_entry_path("dir/sub/file.txt"),
            Ok("dir/sub/file.txt".to_string())
        );
        assert_eq!(
            sanitize_archive_entry_path("dir\\sub\\file.txt"),
            Ok("dir/sub/file.txt".to_string())
        );
        assert_eq!(
            sanitize_archive_entry_path("./a//b/./c.txt"),
            Ok("a/b/c.txt".to_string())
        );
        assert_eq!(
            sanitize_archive_entry_path("a/../b.txt"),
            Ok("b.txt".to_string())
        );
        assert_eq!(
            sanitize_archive_entry_path("a/b/.."),
            Ok("a".to_string())
        );
        for unsafe_path in [
            "../evil.txt",
            "..\\evil.txt",
            "a/../../evil.txt",
            "/etc/passwd",
            "\\Windows\\evil.dll",
            "C:\\evil.dll",
            "C:evil.dll",
            "..",
            "",
            ".",
            "a\0b",
            "a:b",
        ] {
            assert_eq!(
                sanitize_archive_entry_path(unsafe_path),
                Err(ArchiveError::UnsafePath),
                "path {unsafe_path:?}"
            );
        }

        assert_eq!(
            archive_entry_destination(r"C:\Out", "dir/file.txt"),
            Ok("C:/Out/dir/file.txt".to_string())
        );
        assert_eq!(
            archive_entry_destination("/tmp/out/", "a/b"),
            Ok("/tmp/out/a/b".to_string())
        );
        assert!(archive_entry_destination(r"C:\Out", "../Out2/evil").is_err());

        assert!(is_within_directory(r"C:\Out", r"C:\Out\a\b.txt"));
        assert!(is_within_directory(r"C:\Out", r"c:\out\x"));
        assert!(is_within_directory(r"C:\Out", r"C:\Out"));
        assert!(!is_within_directory(r"C:\Out", r"C:\Out2\evil"));
        assert!(!is_within_directory(r"C:\Out", r"C:\Windows\x"));

        let destination = validate_archive_entry_default(
            ArchiveEntryCheck {
                external_attributes: 0,
                length: 100,
                full_name: "dir/file.txt",
            },
            r"C:\Out",
        )
        .unwrap();
        assert_eq!(destination, "C:/Out/dir/file.txt");
        assert_eq!(
            validate_archive_entry_default(
                ArchiveEntryCheck {
                    external_attributes: UNIX_SYMLINK_TYPE << 16,
                    length: 1,
                    full_name: "link",
                },
                r"C:\Out"
            ),
            Err(ArchiveError::UnsafeSymlink)
        );
        assert_eq!(
            validate_archive_entry_default(
                ArchiveEntryCheck {
                    external_attributes: 0,
                    length: -1,
                    full_name: "file",
                },
                r"C:\Out"
            ),
            Err(ArchiveError::OversizedFile)
        );
        assert_eq!(
            validate_archive_entry(
                ArchiveEntryCheck {
                    external_attributes: 0,
                    length: 10,
                    full_name: "file",
                },
                r"C:\Out",
                5
            ),
            Err(ArchiveError::OversizedFile)
        );
        assert_eq!(
            validate_archive_entry_default(
                ArchiveEntryCheck {
                    external_attributes: 0,
                    length: 1,
                    full_name: "../escape",
                },
                r"C:\Out"
            ),
            Err(ArchiveError::UnsafePath)
        );

        let mut budget = ExtractionBudget::new();
        assert_eq!(budget.archives(), 0);
        budget.consume_archive().unwrap();
        budget.consume_entry().unwrap();
        budget.consume_bytes(100).unwrap();
        assert_eq!(budget.entries(), 1);
        assert_eq!(budget.total_bytes(), 100);

        let mut tiny = ExtractionBudget::with_limits(10, 1, 1);
        tiny.consume_archive().unwrap();
        assert_eq!(tiny.consume_archive(), Err(ArchiveError::TooManyNestedArchives));
        tiny.consume_entry().unwrap();
        assert_eq!(tiny.consume_entry(), Err(ArchiveError::TooManyFiles));
        tiny.consume_bytes(6).unwrap();
        assert_eq!(tiny.consume_bytes(5), Err(ArchiveError::TooLarge));
        assert_eq!(ArchiveError::TooLarge.i18n_key(), "error.archive.too_large");
        assert_eq!(ArchiveError::UnsafePath.i18n_key(), "error.archive.unsafe_path");
        assert_eq!(ArchiveError::UnsafeSymlink.i18n_key(), "error.archive.symlink");
    }
}
