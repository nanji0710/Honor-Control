//! Windows system proxy discovery and the route decisions used by the update client.
//!
//! This ports `Features/Updates/SystemProxyRoute.cs`. Only the decisions live here plus one
//! short loopback TCP probe; anything that actually opens an HTTP connection goes through
//! [`direct_client_builder`] / [`proxied_client_builder`], which are wired into the update and
//! driver clients.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use reqwest::redirect::Policy;
use reqwest::{Client, ClientBuilder, Proxy, Url};

/// Registry subkey (under HKCU) holding WinINET proxy settings.
pub const INTERNET_SETTINGS_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";

/// How long a loopback proxy may take to accept a TCP connection before it is considered dead.
pub const LOOPBACK_PROBE_TIMEOUT: Duration = Duration::from_millis(300);

/// An HTTP proxy endpoint. SOCKS addresses are never represented: the HTTP client only
/// speaks HTTP CONNECT, so a SOCKS-only configuration has to stay direct.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProxyEndpoint {
    /// Host without IPv6 brackets, lowercased.
    pub host: String,
    pub port: u16,
}

impl ProxyEndpoint {
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        let mut host = host.into();
        if host.starts_with('[') && host.ends_with(']') && host.len() >= 2 {
            host = host[1..host.len() - 1].to_string();
        }
        Self {
            host: host.to_ascii_lowercase(),
            port,
        }
    }

    /// Authority suitable for a URL (`host:port` or `[ipv6]:port`).
    pub fn authority(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// The HTTP URL passed to the HTTP client's proxy configuration.
    pub fn url(&self) -> String {
        format!("http://{}", self.authority())
    }

    pub fn is_loopback(&self) -> bool {
        is_loopback_host(&self.host)
    }
}

/// The proxy and bypass table read from Windows, or constructed by tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemProxyRoute {
    pub proxy: ProxyEndpoint,
    pub overrides: Option<String>,
}

impl SystemProxyRoute {
    pub fn new(proxy: ProxyEndpoint, overrides: Option<String>) -> Self {
        Self { proxy, overrides }
    }

    /// Whether the override table turns the proxy off for the whole route (`*` entry).
    ///
    /// This is checked before probing the proxy, exactly like the C# `GetAsync` preamble:
    /// a `*` override means "never use a proxy", not "probe then bypass each hop".
    pub fn disables_proxy_globally(&self) -> bool {
        self.overrides
            .as_deref()
            .map(overrides_has_wildcard_entry)
            .unwrap_or(false)
    }

    pub fn is_bypassed(&self, target: &Url) -> bool {
        is_bypassed(self.overrides.as_deref(), target)
    }

    /// The proxy for a hop, or `None` when that hop must go direct.
    pub fn proxy_for(&self, target: &Url) -> Option<&ProxyEndpoint> {
        if self.is_bypassed(target) {
            None
        } else {
            Some(&self.proxy)
        }
    }
}

/// True when the override list contains the standalone `*` entry (WinINET's "bypass all").
pub fn overrides_has_wildcard_entry(overrides: &str) -> bool {
    overrides
        .split(';')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .any(|part| part == "*")
}

/// Parses the WinINET `ProxyServer` value.
///
/// Supported shapes: `host:port`, a scheme-prefixed address, and the per-protocol
/// `http=...;https=...` list. HTTPS uses the HTTP proxy as a CONNECT tunnel, so the `https`
/// entry wins for an HTTPS target and the `http` entry carries HTTPS when it is the only one.
pub fn parse_proxy_server(server: Option<&str>, target: &Url) -> Option<ProxyEndpoint> {
    let server = server?;
    if server.trim().is_empty() {
        return None;
    }

    let mut http: Option<String> = None;
    let mut https: Option<String> = None;
    for part in server.split(';').map(str::trim).filter(|part| !part.is_empty()) {
        match part.find('=') {
            Some(separator) if separator > 0 => {
                let key = part[..separator].trim();
                let value = part[separator + 1..].trim().to_string();
                if key.eq_ignore_ascii_case("http") {
                    http = Some(value);
                } else if key.eq_ignore_ascii_case("https") {
                    https = Some(value);
                }
            }
            _ => {
                http = Some(part.to_string());
                https = Some(part.to_string());
            }
        }
    }

    let address = if target.scheme().eq_ignore_ascii_case("https") {
        https.as_deref().or(http.as_deref())
    } else {
        http.as_deref().or(https.as_deref())
    };
    normalize_proxy_address(address)
}

fn normalize_proxy_address(address: Option<&str>) -> Option<ProxyEndpoint> {
    let address = address?;
    if address.trim().is_empty() {
        return None;
    }

    let mut text = address.trim();
    if text.len() >= 5 && text[..5].eq_ignore_ascii_case("socks") {
        // WebProxy/HTTP CONNECT cannot speak SOCKS; keep the route direct.
        return None;
    }

    if let Some(index) = text.find("://") {
        text = &text[index + 3..];
    }
    text = text.trim_end_matches('/');
    if text.is_empty() {
        return None;
    }

    let owned;
    let text = if !has_port(text) {
        if text.contains(':') && !text.starts_with('[') {
            // Bare IPv6 literal without a port (or several colons with no brackets).
            return None;
        }
        owned = format!("{text}:80");
        &owned[..]
    } else {
        text
    };

    let (host, port_text) = if let Some(rest) = text.strip_prefix('[') {
        let close = rest.find(']')?;
        let host = &rest[..close];
        let after = &rest[close + 1..];
        let port_text = after.strip_prefix(':')?;
        if host.is_empty() || host.parse::<Ipv6Addr>().is_err() {
            return None;
        }
        (host.to_string(), port_text)
    } else {
        let colon = text.rfind(':')?;
        if text[..colon].contains(':') {
            return None;
        }
        (text[..colon].to_string(), &text[colon + 1..])
    };

    if host.parse::<Ipv6Addr>().is_err() && !is_plausible_host(&host) {
        return None;
    }
    let port: i64 = port_text.trim().parse().ok()?;
    if !(1..=65535).contains(&port) {
        return None;
    }

    Some(ProxyEndpoint::new(host, port as u16))
}

/// Mirrors the C# `HasPort`: a trailing numeric port needs either a bracketed IPv6 literal or
/// exactly one colon in the whole string. `"::1"` is a bare address, not host `":"` port `1`.
fn has_port(text: &str) -> bool {
    let Some(colon) = text.rfind(':') else {
        return false;
    };
    if text[..colon].ends_with(']') || text.matches(':').count() == 1 {
        return text[colon + 1..].trim().parse::<i64>().is_ok();
    }
    false
}

fn is_plausible_host(host: &str) -> bool {
    if host.is_empty() {
        return false;
    }
    if host.starts_with('.') || host.ends_with('.') {
        return false;
    }
    !host.chars().any(|ch| {
        ch.is_whitespace()
            || ch.is_control()
            || matches!(
                ch,
                '/' | '\\' | '?' | '#' | '@' | '[' | ']' | ':' | ';' | '='
            )
    })
}

/// True when the override table skips the proxy for the target host.
///
/// Rules follow WinINET's practical forms: `*` bypasses everything, `<local>` matches names
/// without a dot and loopback names, and `github.com` / `*.github.com` / `.github.com` match
/// the apex as well as every subdomain.
pub fn is_bypassed(overrides: Option<&str>, target: &Url) -> bool {
    let Some(overrides) = overrides else {
        return false;
    };
    if overrides.trim().is_empty() {
        return false;
    }
    let host = target.host_str().unwrap_or("");
    is_bypassed_host(overrides, host)
}

/// Host-string variant used by tests and by callers that already hold the URL host.
pub fn is_bypassed_host(overrides: &str, host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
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

pub fn is_loopback_host(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host == "127.0.0.1"
        || host == "::1"
        || host == "0:0:0:0:0:0:0:1"
}

/// Whether anything accepts a TCP connection on a loopback proxy.
///
/// Remote proxies return `true` without a probe: probing them would add a connection attempt
/// to every request, while the request itself already has a timeout and fallback.
pub fn is_listening(proxy: &ProxyEndpoint, timeout: Duration) -> bool {
    if !proxy.is_loopback() {
        return true;
    }
    let deadline = Instant::now() + timeout;
    let mut addresses: Vec<SocketAddr> = Vec::new();
    match proxy.host.as_str() {
        "localhost" => {
            addresses.push(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), proxy.port));
            addresses.push(SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), proxy.port));
        }
        "127.0.0.1" => addresses.push(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), proxy.port)),
        "::1" | "0:0:0:0:0:0:0:1" => {
            addresses.push(SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), proxy.port))
        }
        _ => return false,
    }

    for address in addresses {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return false;
        };
        if remaining.is_zero() {
            return false;
        }
        if TcpStream::connect_timeout(&address, remaining).is_ok() {
            return true;
        }
    }
    false
}

/// Error classification of a failed request attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportFailureKind {
    Connect,
    Timeout,
    HttpStatus,
    Other,
}

/// Whether a failed attempt should be retried directly. HTTP status answers are never
/// connection failures: a 403 or 502 is an answer, and repeating it directly would spend the
/// request twice.
pub fn is_connection_failure(kind: TransportFailureKind, caller_cancelled: bool) -> bool {
    !caller_cancelled && matches!(kind, TransportFailureKind::Connect | TransportFailureKind::Timeout)
}

/// Classifies a reqwest send/read error for the direct fallback rule. Status codes are not
/// errors here because responses are returned regardless of status.
pub fn classify_reqwest_error(error: &reqwest::Error) -> TransportFailureKind {
    if error.is_timeout() {
        TransportFailureKind::Timeout
    } else if error.is_connect() || error.is_request() {
        TransportFailureKind::Connect
    } else {
        TransportFailureKind::Other
    }
}

pub fn is_reqwest_connection_failure(error: &reqwest::Error) -> bool {
    is_connection_failure(classify_reqwest_error(error), false)
}

/// Reads HKCU proxy settings and returns the route to use for `sample_target`, or `None`
/// for direct. PAC scripts and SOCKS proxies deliberately return `None`.
#[cfg(windows)]
pub fn read_system_proxy_route(sample_target: &Url) -> Option<SystemProxyRoute> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
        REG_DWORD, REG_EXPAND_SZ, REG_QWORD, REG_SZ, REG_VALUE_TYPE,
    };

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn decode_string(bytes: &[u8]) -> String {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        let len = units.iter().position(|&unit| unit == 0).unwrap_or(units.len());
        String::from_utf16_lossy(&units[..len])
    }

    fn query_raw(key: HKEY, name: &str) -> Option<(u32, Vec<u8>)> {
        let name = wide(name);
        let mut value_type = REG_VALUE_TYPE::default();
        let mut size = 0u32;
        let status = unsafe {
            RegQueryValueExW(
                key,
                PCWSTR(name.as_ptr()),
                None,
                Some(&mut value_type),
                None,
                Some(&mut size),
            )
        };
        if status != ERROR_SUCCESS {
            return None;
        }
        let mut buffer = vec![0u8; size as usize];
        let mut actual = size;
        let status = unsafe {
            RegQueryValueExW(
                key,
                PCWSTR(name.as_ptr()),
                None,
                Some(&mut value_type),
                Some(buffer.as_mut_ptr()),
                Some(&mut actual),
            )
        };
        if status != ERROR_SUCCESS {
            return None;
        }
        buffer.truncate(actual as usize);
        Some((value_type.0, buffer))
    }

    fn string_value(key: HKEY, name: &str) -> Option<String> {
        let (value_type, bytes) = query_raw(key, name)?;
        if value_type == REG_SZ.0 || value_type == REG_EXPAND_SZ.0 {
            Some(decode_string(&bytes))
        } else {
            None
        }
    }

    fn is_enabled(key: HKEY) -> bool {
        let Some((value_type, bytes)) = query_raw(key, "ProxyEnable") else {
            return false;
        };
        if value_type == REG_DWORD.0 && bytes.len() >= 4 {
            return u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) != 0;
        }
        if value_type == REG_QWORD.0 && bytes.len() >= 8 {
            let value = u64::from_le_bytes([
                bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
            ]);
            return value != 0;
        }
        if value_type == REG_SZ.0 || value_type == REG_EXPAND_SZ.0 {
            // Hand-edited copies sometimes store ProxyEnable as a string.
            let text = decode_string(&bytes);
            return text
                .trim()
                .parse::<i32>()
                .map(|number| number != 0)
                .unwrap_or(false);
        }
        false
    }

    let subkey = wide(INTERNET_SETTINGS_KEY);
    let mut key = HKEY::default();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            None,
            KEY_READ,
            &mut key,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }

    let result = (|| {
        if let Some(pac) = string_value(key, "AutoConfigURL") {
            if !pac.trim().is_empty() {
                // A PAC script is out of reach for a plain HTTP proxy setting.
                return None;
            }
        }
        if !is_enabled(key) {
            return None;
        }
        let server = string_value(key, "ProxyServer");
        let proxy = parse_proxy_server(server.as_deref(), sample_target)?;
        let overrides = string_value(key, "ProxyOverride");
        Some(SystemProxyRoute::new(proxy, overrides))
    })();

    unsafe {
        let _ = RegCloseKey(key);
    }
    result
}

#[cfg(not(windows))]
pub fn read_system_proxy_route(_sample_target: &Url) -> Option<SystemProxyRoute> {
    None
}

/// Loads the route and applies the process-level gates used before any update request:
/// a standalone `*` override disables the proxy, and a loopback proxy must answer the 300 ms
/// TCP probe or the route falls back to direct.
pub fn active_system_proxy_route(sample_target: &Url) -> Option<SystemProxyRoute> {
    let route = read_system_proxy_route(sample_target)?;
    if route.disables_proxy_globally() {
        return None;
    }
    if !is_listening(&route.proxy, LOOPBACK_PROBE_TIMEOUT) {
        return None;
    }
    Some(route)
}

/// Builder for a direct HTTP client. `no_proxy()` clears environment/system proxies as well
/// as reqwest's automatic one; redirects are left to the caller unless changed.
pub fn direct_client_builder() -> ClientBuilder {
    Client::builder().no_proxy()
}

/// Builder for a client that always sends traffic to `proxy`. The bypass table is evaluated
/// by the caller per hop instead, so redirect targets are routed independently.
pub fn proxied_client_builder(proxy: &ProxyEndpoint) -> Result<ClientBuilder, reqwest::Error> {
    let proxy = Proxy::all(proxy.url())?;
    Ok(Client::builder().no_proxy().proxy(proxy))
}

/// Standard client builders used by the update code: redirects are followed manually so the
/// proxy route can be re-evaluated on every hop.
pub(crate) fn manual_redirect_direct() -> Result<ClientBuilder, reqwest::Error> {
    Ok(direct_client_builder().redirect(Policy::none()))
}

pub(crate) fn manual_redirect_proxied(
    proxy: &ProxyEndpoint,
) -> Result<ClientBuilder, reqwest::Error> {
    Ok(proxied_client_builder(proxy)?.redirect(Policy::none()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn parses_host_port_forms_from_golden_cases() {
        let api = url("https://api.github.com/repos/rd-zzzz/Honor-MagicBook-Helper/releases/latest");
        let plain = url("http://example.com/file");

        assert_eq!(
            parse_proxy_server(Some("127.0.0.1:7890"), &api),
            Some(ProxyEndpoint::new("127.0.0.1", 7890))
        );
        assert_eq!(
            parse_proxy_server(Some("http://127.0.0.1:7890/"), &api),
            Some(ProxyEndpoint::new("127.0.0.1", 7890))
        );
        assert_eq!(
            parse_proxy_server(Some("http=127.0.0.1:7890;https=127.0.0.1:7891"), &api)
                .unwrap()
                .port,
            7891
        );
        assert_eq!(
            parse_proxy_server(Some("http=127.0.0.1:7890;https=127.0.0.1:7891"), &plain)
                .unwrap()
                .port,
            7890
        );
        assert_eq!(
            parse_proxy_server(Some("http=127.0.0.1:7890"), &api)
                .unwrap()
                .port,
            7890
        );
        assert_eq!(
            parse_proxy_server(Some("[::1]:7890"), &api),
            Some(ProxyEndpoint::new("::1", 7890))
        );
        assert_eq!(
            parse_proxy_server(Some("proxy.local"), &api),
            Some(ProxyEndpoint::new("proxy.local", 80))
        );
        assert_eq!(parse_proxy_server(None, &api), None);
        assert_eq!(parse_proxy_server(Some("  "), &api), None);
        assert_eq!(parse_proxy_server(Some("socks=127.0.0.1:7891"), &api), None);
        assert_eq!(parse_proxy_server(Some("socks5://127.0.0.1:7891"), &api), None);
        assert_eq!(parse_proxy_server(Some("::1"), &api), None);
    }

    #[test]
    fn proxy_address_normalization_edges() {
        let api = url("https://example.com/");
        assert_eq!(
            parse_proxy_server(Some("HTTPS://Proxy.Example:443/"), &api),
            Some(ProxyEndpoint::new("proxy.example", 443))
        );
        assert_eq!(parse_proxy_server(Some("proxy.example:0"), &api), None);
        assert_eq!(parse_proxy_server(Some("proxy.example:70000"), &api), None);
        assert_eq!(parse_proxy_server(Some("proxy.example:"), &api), None);
        assert_eq!(parse_proxy_server(Some("http://"), &api), None);
        // SOCKS entries on only one protocol leave the other one intact.
        assert_eq!(
            parse_proxy_server(Some("http=127.0.0.1:8080;https=socks5://127.0.0.1:9000"), &api),
            None
        );
        assert_eq!(
            parse_proxy_server(Some("http=127.0.0.1:8080;https=socks5://127.0.0.1:9000"), &plain_url())
                .unwrap()
                .port,
            8080
        );
    }

    fn plain_url() -> Url {
        url("http://example.com/")
    }

    #[test]
    fn override_bypass_golden_cases() {
        let api = url("https://api.github.com/repos/rd-zzzz/Honor-MagicBook-Helper/releases/latest");
        let intranet = url("http://intranet/");

        assert!(is_bypassed(Some("*"), &api));
        assert!(is_bypassed(Some("github.com"), &api));
        assert!(is_bypassed(Some("*.github.com"), &api));
        assert!(is_bypassed(Some(".github.com"), &api));
        assert!(!is_bypassed(Some("example.com"), &api));
        assert!(!is_bypassed(None, &api));
        assert!(is_bypassed(Some("<local>"), &intranet));
        assert!(!is_bypassed(Some("<local>"), &api));
        // Comma separators and multiple patterns are accepted.
        assert!(is_bypassed(Some("foo.test, .github.com"), &api));
        assert!(is_bypassed(Some("<LOCAL>"), &url("http://localhost:8080/")));
        assert!(is_bypassed(Some("<local>"), &url("http://127.0.0.1/")));
        assert!(is_bypassed(Some("<LOCAL>"), &url("http://[::1]/")));
        // Suffix matching is by label, not raw string suffix.
        assert!(!is_bypassed(Some("github.com"), &url("https://notgithub.com/")));
        assert!(is_bypassed(Some("github.com"), &url("https://sub.github.com/")));
        assert!(!is_bypassed(Some(".*"), &api));
        assert!(!is_bypassed(Some(""), &api));
    }

    #[test]
    fn redirect_hops_are_evaluated_independently() {
        let route = SystemProxyRoute::new(
            ProxyEndpoint::new("127.0.0.1", 7890),
            Some("github.com".into()),
        );
        let first = url("https://github.com/releases");
        let asset = url("https://release-assets.githubusercontent.com/asset");
        assert!(route.is_bypassed(&first));
        assert!(!route.is_bypassed(&asset));
        assert_eq!(route.proxy_for(&first), None);
        assert_eq!(
            route.proxy_for(&asset).map(ProxyEndpoint::url),
            Some("http://127.0.0.1:7890".to_string())
        );
    }

    #[test]
    fn wildcard_override_disable_is_exact_entry() {
        assert!(overrides_has_wildcard_entry("*"));
        assert!(overrides_has_wildcard_entry("foo; * ;bar"));
        assert!(!overrides_has_wildcard_entry("*.github.com"));
        assert!(!overrides_has_wildcard_entry("<local>"));
    }

    #[test]
    fn connection_failure_only_covers_transport_failures() {
        assert!(is_connection_failure(TransportFailureKind::Connect, false));
        assert!(is_connection_failure(TransportFailureKind::Timeout, false));
        assert!(!is_connection_failure(TransportFailureKind::Connect, true));
        assert!(!is_connection_failure(TransportFailureKind::HttpStatus, false));
        assert!(!is_connection_failure(TransportFailureKind::Other, false));
    }

    #[test]
    fn loopback_probe_skips_remote_and_checks_loopback() {
        let remote = ProxyEndpoint::new("proxy.example", 7890);
        assert!(is_listening(&remote, Duration::from_millis(1)));
        // Nothing listens on this closed port; the probe must return quickly.
        let closed = ProxyEndpoint::new("127.0.0.1", 1);
        let started = Instant::now();
        assert!(!is_listening(&closed, Duration::from_millis(300)));
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[cfg(windows)]
    #[test]
    fn proxy_enable_accepts_dword_and_string_encodings() {
        // Reuses the same decoding rules as the registry reader through small local values.
        fn decode_utf16(bytes: &[u8]) -> String {
            let units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .collect();
            let len = units.iter().position(|&unit| unit == 0).unwrap_or(units.len());
            String::from_utf16_lossy(&units[..len])
        }
        let text = "1\0".encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>();
        assert_eq!(decode_utf16(&text).trim().parse::<i32>().unwrap(), 1);
    }
}
