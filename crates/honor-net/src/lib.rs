//! Networking, update and driver-catalog support for HonorMagicBook Helper.
//!
//! The crate is deliberately self-contained so the Rust application does not depend on the
//! C# implementation's HTTP helpers or its Windows-only WMI classes. Pure validation and
//! parsing functions are public so they can be unit-tested without a network or hardware.

pub mod catalog_match;
pub mod drivers;
pub mod proxy;
pub mod update;

/// True when `host` equals `domain` or is a subdomain of it. The dot before the suffix is
/// load-bearing: `EndsWith("honor.com")` would accept `notahonor.com`.
pub fn is_host_within(host: &str, domain: &str) -> bool {
    let host = host.trim_end_matches('.');
    let domain = domain.trim_start_matches('.');
    host.eq_ignore_ascii_case(domain)
        || (host.len() > domain.len()
            && host.as_bytes()[host.len() - domain.len() - 1] == b'.'
            && host[host.len() - domain.len()..].eq_ignore_ascii_case(domain))
}

pub(crate) fn build_runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}

#[cfg(test)]
mod tests {
    use super::is_host_within;

    #[test]
    fn host_suffix_requires_label_boundary() {
        assert!(is_host_within("github.com", "github.com"));
        assert!(is_host_within("api.github.com", "github.com"));
        assert!(is_host_within("API.GITHUB.COM", "github.com"));
        assert!(!is_host_within("notgithub.com", "github.com"));
        assert!(!is_host_within("github.com.evil.example", "github.com"));
    }
}
