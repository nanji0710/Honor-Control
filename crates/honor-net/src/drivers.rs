//! HONOR driver update catalog, driver download staging, safe archive extraction and the
//! pnputil transfer result structures.
//!
//! Ports the pure/network logic from `Features/Drivers/DriverUpdateService.cs`,
//! `DriverArchive.cs` and `DriverTransferService.cs`. Hardware discovery, WinTrust signature
//! checks, ACL changes and UAC elevation stay in the platform/application layer.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use zip::ZipArchive;

use crate::proxy;

pub const CHECK_URL: &str =
    "https://update.platform.hihonorcloud.com/hid_and_common/v2/CheckEx.action?latest=true&verType=true&defenceHijack=true";
pub const LAPTOP_PRODUCT_ID: &str = "CMCG10000120";
pub const SUPPORT_REQUEST_CONCURRENCY: usize = 6;

/// The platform request is only the fast path; waiting ten seconds keeps the UI responsive
/// before falling back to the support catalog.
pub const PLATFORM_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Whole support-catalog endpoint attempt (product lookup plus package lists).
pub const SUPPORT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// HEAD availability probe for one driver package.
pub const AVAILABILITY_PROBE_TIMEOUT: Duration = Duration::from_secs(10);
/// Download connect/header timeout (C# `DriverUpdateService.ConnectTimeout`).
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Maximum silence between two download body reads.
pub const DOWNLOAD_STALL_TIMEOUT: Duration = Duration::from_secs(60);
/// Whole driver download budget (the C# `HttpClient.Timeout`).
pub const HTTP_TOTAL_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Official HONOR domains. Matching requires an exact domain or a subdomain.
pub const OFFICIAL_DRIVER_DOMAINS: [&str; 4] = [
    "honor.com",
    "hihonor.com",
    "hihonorcloud.com",
    "hihonorcdn.com",
];

#[derive(Debug, thiserror::Error)]
pub enum DriverError {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("network error: {0}")]
    Network(#[from] reqwest::Error),
    #[error("the request timed out")]
    Timeout,
    #[error("invalid data: {0}")]
    InvalidData(String),
    #[error("invalid URL: {0}")]
    InvalidUrl(String),
    #[error("HTTP status {0}")]
    HttpStatus(u16),
    #[error("the HONOR update platform rejected the response: {0}")]
    Rejected(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriverComponent {
    pub id: i32,
    pub name: String,
    pub display_name: String,
    pub current_version: String,
    pub package_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_name: Option<String>,
}

impl DriverComponent {
    pub fn new(
        id: i32,
        name: impl Into<String>,
        display_name: impl Into<String>,
        current_version: impl Into<String>,
        package_type: impl Into<String>,
    ) -> Self {
        Self {
            id,
            name: name.into(),
            display_name: display_name.into(),
            current_version: current_version.into(),
            package_type: package_type.into(),
            device_name: None,
            app_name: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverUpdate {
    pub component: DriverComponent,
    pub version: String,
    pub version_id: String,
    pub download_base_url: String,
    pub size: i64,
    pub sha256: Option<String>,
    pub release_date: Option<String>,
    pub is_update: bool,
    pub package_title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DriverCheckResult {
    pub components: Vec<DriverComponent>,
    pub updates: Vec<DriverUpdate>,
    pub available_versions: BTreeMap<i32, String>,
    pub is_complete: bool,
    pub platform_succeeded: bool,
    pub answered_component_ids: BTreeSet<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriverDownloadPhase {
    Connecting,
    Downloading,
    Verifying,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DriverDownloadProgress {
    pub phase: DriverDownloadPhase,
    pub bytes_written: u64,
    pub total_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineIdentity {
    pub device_name: String,
    pub c_version: String,
    pub processor_name: String,
    pub memory_gb: i32,
    pub identifiers: Vec<String>,
}

// ---------------------------------------------------------------------------------------
// Platform request / response
// ---------------------------------------------------------------------------------------

/// Builds the JSON body posted to `CheckEx.action`.
pub fn build_platform_request(
    components: &[DriverComponent],
    machine: &MachineIdentity,
    helper_version: &str,
    ui_language: &str,
    os_version: &str,
) -> Value {
    let server_components: Vec<&DriverComponent> =
        components.iter().filter(|component| component.id > 0).collect();
    let mut dashboard = String::new();
    for component in &server_components {
        dashboard.push_str(&component.name);
        dashboard.push(':');
        dashboard.push_str(&component.current_version);
        dashboard.push(';');
    }

    let request_components: Vec<Value> = server_components
        .iter()
        .map(|component| {
            json!({
                "AppName": component.app_name.as_deref().unwrap_or(&component.name),
                "PackageName": component.name,
                "PackageType": component.package_type,
                "PackageVersionCode": component.current_version,
                "PackageVersionName": helper_version,
                "componentID": component.id.to_string(),
            })
        })
        .collect();

    json!({
        "components": request_components,
        "rules": {
            "C_version": machine.c_version,
            "Dashboard": dashboard,
            "DashboardFlash": "",
            "DeviceName": machine.device_name,
            "FirmWare": "",
            "Language": ui_language,
            "OS": os_version,
            "deviceId": "",
            "udid": "",
        }
    })
}

fn json_kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "Null",
        Value::Bool(true) => "True",
        Value::Bool(false) => "False",
        Value::Number(_) => "Number",
        Value::String(_) => "String",
        Value::Array(_) => "Array",
        Value::Object(_) => "Object",
    }
}

/// Mirrors `DriverUpdateService.TryParsePlatformResponse`.
pub fn try_parse_platform_response(root: &Value) -> Result<&[Value], String> {
    let Some(object) = root.as_object() else {
        return Err(format!("root={}", json_kind(root)));
    };
    let Some(status) = object.get("status") else {
        return Err("missing status".into());
    };
    if status.as_str() != Some("0") {
        return Err(format!("status={status}"));
    }
    let Some(components) = object.get("components") else {
        return Err("missing components".into());
    };
    let Some(array) = components.as_array() else {
        return Err(format!("components={}", json_kind(components)));
    };
    Ok(array.as_slice())
}

fn json_text(value: &Value, name: &str) -> Option<String> {
    value.get(name).map(|item| match item {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Array(_) | Value::Object(_) => item.to_string(),
    })
}

fn try_int(value: &Value, name: &str) -> Option<i32> {
    json_text(value, name)?.trim().parse::<i32>().ok()
}

/// Parses platform component entries into updates and highest available versions.
pub fn parse_platform_updates(
    server_components: &[Value],
    components: &[DriverComponent],
) -> (Vec<DriverUpdate>, BTreeMap<i32, String>) {
    let mut updates: Vec<DriverUpdate> = Vec::new();
    let mut available_versions: BTreeMap<i32, String> = BTreeMap::new();
    let by_id: BTreeMap<i32, &DriverComponent> = components
        .iter()
        .map(|component| (component.id, component))
        .collect();

    for item in server_components {
        let Some(id) = try_int(item, "componentID") else {
            continue;
        };
        let Some(component) = by_id.get(&id) else {
            continue;
        };
        let version = json_text(item, "version")
            .or_else(|| json_text(item, "name"))
            .unwrap_or_default();
        if !version.trim().is_empty() {
            let replace = match available_versions.get(&id) {
                Some(existing) => compare_versions(&version, existing) > 0,
                None => true,
            };
            if replace {
                available_versions.insert(id, version.clone());
            }
        }
        let url = json_text(item, "url").unwrap_or_default();
        if version.trim().is_empty() || url.trim().is_empty() {
            continue;
        }
        let size = json_text(item, "size")
            .and_then(|text| text.trim().parse::<i64>().ok())
            .unwrap_or(0);
        let sha256 = json_text(item, "sha256").or_else(|| json_text(item, "hash"));
        let release_date = normalize_release_date(
            json_text(item, "releaseDate")
                .or_else(|| json_text(item, "updateTime"))
                .or_else(|| json_text(item, "date"))
                .as_deref(),
        );
        updates.push(DriverUpdate {
            component: (*component).clone(),
            is_update: is_newer_version(&version, &component.current_version),
            version,
            version_id: json_text(item, "versionID").unwrap_or_default(),
            download_base_url: url,
            size,
            sha256,
            release_date,
            package_title: None,
        });
    }
    (updates, available_versions)
}

/// Parses a validated platform response for the requested components.
pub fn parse_platform_response(
    root: &Value,
    components: &[DriverComponent],
) -> Result<(Vec<DriverUpdate>, BTreeMap<i32, String>), String> {
    let server_components = try_parse_platform_response(root)?;
    Ok(parse_platform_updates(server_components, components))
}

/// Sends the platform POST request (direct, no system proxy) with the 10 second budget.
pub fn check_platform(
    components: &[DriverComponent],
    machine: &MachineIdentity,
    helper_version: &str,
    ui_language: &str,
    os_version: &str,
) -> Result<(Vec<DriverUpdate>, BTreeMap<i32, String>), DriverError> {
    let request = build_platform_request(
        components,
        machine,
        helper_version,
        ui_language,
        os_version,
    );
    let url = Url::parse(CHECK_URL).map_err(|error| DriverError::InvalidUrl(error.to_string()))?;
    let runtime = crate::build_runtime()?;
    runtime.block_on(async move {
        let client = proxy::direct_client_builder()
            .connect_timeout(PLATFORM_REQUEST_TIMEOUT)
            .build()?;
        let future = async {
            let response = client.post(url).json(&request).send().await?;
            let status = response.status();
            let bytes = response.bytes().await?;
            Ok::<_, reqwest::Error>((status, bytes))
        };
        let (status, bytes) = tokio::time::timeout(PLATFORM_REQUEST_TIMEOUT, future)
            .await
            .map_err(|_| DriverError::Timeout)?
            .map_err(DriverError::Network)?;
        if !status.is_success() {
            return Err(DriverError::HttpStatus(status.as_u16()));
        }
        let root: Value = serde_json::from_slice(&bytes)
            .map_err(|error| DriverError::InvalidData(format!("invalid JSON: {error}")))?;
        parse_platform_response(&root, components).map_err(DriverError::Rejected)
    })
}

// ---------------------------------------------------------------------------------------
// Support catalog endpoints, JSONP and parsing
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiLanguage {
    Russian,
    Chinese,
    English,
}

impl UiLanguage {
    pub fn from_locale(locale: &str) -> Self {
        let normalized = locale.trim().to_ascii_lowercase();
        if normalized.starts_with("ru") {
            Self::Russian
        } else if normalized.starts_with("zh") {
            Self::Chinese
        } else {
            Self::English
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SupportEndpoint {
    pub api_url: &'static str,
    pub country_code: &'static str,
    pub language: &'static str,
    pub site_code: &'static str,
    pub minimal_parameters: bool,
}

pub const CN_SUPPORT_ENDPOINT: SupportEndpoint = SupportEndpoint {
    api_url: "https://selfservice-cn.honor.com/ccpcmd/services/dispatch/secured/CCPC/EN",
    country_code: "CN",
    language: "zh-cn",
    site_code: "zh_CN_X",
    minimal_parameters: false,
};

pub const GB_SUPPORT_ENDPOINT: SupportEndpoint = SupportEndpoint {
    api_url: "https://selfservice-eu.honor.com/ccpcmd/services/dispatch/secured/CCPC/EN",
    country_code: "GB",
    language: "en",
    site_code: "en_GB_X",
    minimal_parameters: false,
};

pub const UZ_SUPPORT_ENDPOINT: SupportEndpoint = SupportEndpoint {
    api_url: "https://selfservice-ap.honor.com/ccpcmd/services/dispatch/secured/CCPC/EN",
    country_code: "UZ",
    language: "ru",
    site_code: "ru_UZ_X",
    minimal_parameters: false,
};

/// Only the Chinese site lists the packages, and it answers a smaller parameter set.
pub const CHINESE_PACKAGE_ENDPOINT: SupportEndpoint = SupportEndpoint {
    api_url: "https://selfservice-cn.honor.com/ccpcmd/services/dispatch/secured/CCPC/EN",
    country_code: "CN",
    language: "zh-cn",
    site_code: "",
    minimal_parameters: true,
};

/// Russian uses the Russian-language spare first; Chinese the Chinese site; all others the
/// English site. The remaining two sites stay as spares in that order.
pub fn preferred_support_endpoints(language: UiLanguage) -> [SupportEndpoint; 3] {
    match language {
        UiLanguage::Russian => [
            UZ_SUPPORT_ENDPOINT,
            GB_SUPPORT_ENDPOINT,
            CN_SUPPORT_ENDPOINT,
        ],
        UiLanguage::Chinese => [
            CN_SUPPORT_ENDPOINT,
            GB_SUPPORT_ENDPOINT,
            UZ_SUPPORT_ENDPOINT,
        ],
        UiLanguage::English => [
            GB_SUPPORT_ENDPOINT,
            CN_SUPPORT_ENDPOINT,
            UZ_SUPPORT_ENDPOINT,
        ],
    }
}

fn percent_encode(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push('%');
            encoded.push(HEX[(byte >> 4) as usize] as char);
            encoded.push(HEX[(byte & 0x0F) as usize] as char);
        }
    }
    encoded
}

/// Builds the JSONP URL for a support endpoint with the C# parameter order and encoding.
pub fn build_support_jsonp_url(
    endpoint: SupportEndpoint,
    path: &str,
    parameters: &[(&str, &str)],
) -> String {
    let mut query: Vec<(String, String)> = parameters
        .iter()
        .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
        .collect();
    query.push(("areaCode".into(), endpoint.country_code.into()));
    query.push(("langCode".into(), endpoint.language.into()));
    if !endpoint.minimal_parameters {
        query.push(("channelCode".into(), "HONOR".into()));
        query.push(("countryCode".into(), endpoint.country_code.into()));
        query.push(("country".into(), endpoint.country_code.into()));
        query.push(("language".into(), endpoint.language.into()));
        query.push(("siteCode".into(), endpoint.site_code.into()));
    }
    query.push(("jsonp".into(), "callback".into()));
    let encoded = query
        .into_iter()
        .map(|(key, value)| format!("{}={}", percent_encode(&key), percent_encode(&value)))
        .collect::<Vec<_>>()
        .join("&");
    format!("{}{}?{}", endpoint.api_url, path, encoded)
}

/// Extracts and parses the JSON payload inside `callback(...)`.
pub fn parse_jsonp(text: &str) -> Result<Value, DriverError> {
    let start = text.find('(');
    let end = text.rfind(')');
    let (Some(start), Some(end)) = (start, end) else {
        return Err(DriverError::InvalidData(
            "HONOR support returned invalid JSONP.".into(),
        ));
    };
    if end <= start {
        return Err(DriverError::InvalidData(
            "HONOR support returned invalid JSONP.".into(),
        ));
    }
    let payload = &text[start + 1..end];
    serde_json::from_str(payload).map_err(|error| {
        DriverError::InvalidData(format!("HONOR support returned invalid JSONP: {error}"))
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupportProduct {
    pub offering_code: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupportCategory {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupportPackage {
    pub title: String,
    pub version: String,
    pub url: String,
    pub update_time: Option<String>,
    pub category_id: String,
    pub category_name: String,
}

pub fn try_product_list(root: &Value) -> Option<&[Value]> {
    if json_text(root, "responseCode").as_deref() != Some("200") {
        return None;
    }
    root.get("responseData")?
        .get("productList")?
        .as_array()
        .map(Vec::as_slice)
}

pub fn parse_support_products(root: &Value) -> Vec<SupportProduct> {
    let Some(list) = try_product_list(root) else {
        return Vec::new();
    };
    list.iter()
        .map(|item| {
            let offering_code = json_text(item, "offeringCode")
                .or_else(|| json_text(item, "productId"))
                .unwrap_or_default();
            let description = [
                json_text(item, "displayName"),
                json_text(item, "productName"),
                json_text(item, "backName"),
                json_text(item, "keyword"),
            ]
            .into_iter()
            .flatten()
            .filter(|value| !value.trim().is_empty())
            .collect::<Vec<_>>()
            .join(" ");
            SupportProduct {
                offering_code,
                description,
            }
        })
        .filter(|product| !product.offering_code.trim().is_empty())
        .collect()
}

pub fn parse_catalog_categories(root: &Value) -> Option<Vec<SupportCategory>> {
    let list = root.get("responseData")?.get("catalogList")?.as_array()?;
    Some(
        list.iter()
            .map(|item| SupportCategory {
                id: json_text(item, "knowTypeId").unwrap_or_default(),
                name: json_text(item, "knowTypeName").unwrap_or_default(),
            })
            .filter(|category| !category.id.trim().is_empty())
            .collect(),
    )
}

pub fn parse_service_packages(
    root: &Value,
    category_id: &str,
    category_name: &str,
) -> Option<Vec<SupportPackage>> {
    let list = root.get("responseData")?.get("detailList")?.as_array()?;
    Some(
        list.iter()
            .map(|item| {
                let title = json_text(item, "resourceTitle")
                    .filter(|value| !value.trim().is_empty())
                    .unwrap_or_else(|| category_name.to_string());
                let version = normalize_support_version(
                    &json_text(item, "versionNumber").unwrap_or_default(),
                );
                let url = json_text(item, "downloadUrl").unwrap_or_default();
                SupportPackage {
                    title,
                    version,
                    url,
                    update_time: json_text(item, "updateTime"),
                    category_id: category_id.to_string(),
                    category_name: category_name.to_string(),
                }
            })
            .filter(|package| !package.version.trim().is_empty() && !package.url.trim().is_empty())
            .collect(),
    )
}

/// Fetches and decodes a support JSONP endpoint. Support hosts are always contacted
/// directly (`no_proxy`) because a dead local proxy is common in the VPN setups this targets.
pub fn get_support_json(
    endpoint: SupportEndpoint,
    path: &str,
    parameters: &[(&str, &str)],
) -> Result<Value, DriverError> {
    let url = build_support_jsonp_url(endpoint, path, parameters);
    let runtime = crate::build_runtime()?;
    runtime.block_on(async move {
        let client = proxy::direct_client_builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .build()?;
        let future = async {
            let response = client.get(url).send().await?;
            let status = response.status();
            let text = response.text().await?;
            Ok::<_, reqwest::Error>((status, text))
        };
        let (status, text) = tokio::time::timeout(SUPPORT_REQUEST_TIMEOUT, future)
            .await
            .map_err(|_| DriverError::Timeout)?
            .map_err(DriverError::Network)?;
        if !status.is_success() {
            return Err(DriverError::HttpStatus(status.as_u16()));
        }
        parse_jsonp(&text)
    })
}

// ---------------------------------------------------------------------------------------
// Version comparison and component analysis
// ---------------------------------------------------------------------------------------

pub fn version_parts(value: &str) -> Vec<i32> {
    let bytes = value.as_bytes();
    let mut parts = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index].is_ascii_digit() {
            let start = index;
            while index < bytes.len() && bytes[index].is_ascii_digit() {
                index += 1;
            }
            let text = &value[start..index];
            parts.push(text.parse::<i32>().unwrap_or(0));
        } else {
            index += 1;
        }
    }
    parts
}

pub fn compare_version_parts(left: &[i32], right: &[i32]) -> std::cmp::Ordering {
    let length = left.len().max(right.len());
    for index in 0..length {
        let a = left.get(index).copied().unwrap_or(0);
        let b = right.get(index).copied().unwrap_or(0);
        let ordering = a.cmp(&b);
        if ordering != std::cmp::Ordering::Equal {
            return ordering;
        }
    }
    std::cmp::Ordering::Equal
}

fn ordinal_ignore_case_cmp(left: &str, right: &str) -> std::cmp::Ordering {
    left.chars()
        .map(|ch| ch.to_ascii_lowercase())
        .cmp(right.chars().map(|ch| ch.to_ascii_lowercase()))
}

/// Numeric dotted-version comparison, including the C# fallback to case-insensitive string
/// comparison when neither value contains a digit.
pub fn compare_versions(left: &str, right: &str) -> i32 {
    let a = version_parts(left);
    let b = version_parts(right);
    let ordering = compare_version_parts(&a, &b);
    if ordering != std::cmp::Ordering::Equal {
        return if ordering == std::cmp::Ordering::Less {
            -1
        } else {
            1
        };
    }
    if !a.is_empty() && !b.is_empty() {
        return 0;
    }
    match ordinal_ignore_case_cmp(left, right) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

fn is_date_code(value: &str) -> bool {
    value.len() == 8
        && value.starts_with("20")
        && value.bytes().all(|byte| byte.is_ascii_digit())
}

pub fn is_comparable_version(available: &str, installed: &str) -> bool {
    if available.trim().is_empty() || installed.trim().is_empty() || installed == "0" {
        return false;
    }
    if is_date_code(available) != is_date_code(installed) {
        return false;
    }
    let available_parts = version_parts(available);
    let installed_parts = version_parts(installed);
    if available_parts.is_empty() || installed_parts.is_empty() {
        return false;
    }
    available_parts.len().abs_diff(installed_parts.len()) <= 1
}

pub fn is_newer_version(available: &str, installed: &str) -> bool {
    is_comparable_version(available, installed) && compare_versions(available, installed) > 0
}

pub fn collect_answered_component_ids(sources: &[&[i32]]) -> BTreeSet<i32> {
    let mut result = BTreeSet::new();
    for source in sources {
        result.extend(source.iter().copied());
    }
    result
}

pub fn are_all_components_answered(
    components: &[DriverComponent],
    answered_ids: &BTreeSet<i32>,
) -> bool {
    let mut saw_any = false;
    for component in components {
        if component.id <= 0
            || component.id == 87
            || component.id == 88
            || component.current_version.trim().is_empty()
            || component.current_version == "0"
        {
            continue;
        }
        saw_any = true;
        if !answered_ids.contains(&component.id) {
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

/// Mirrors `DriverManagerForm.HaveComponentIdsChanged`.
pub fn have_component_ids_changed(
    current: &[DriverComponent],
    updated: &[DriverComponent],
) -> bool {
    if current.len() != updated.len() {
        return true;
    }
    current
        .iter()
        .zip(updated.iter())
        .any(|(left, right)| left.id != right.id)
}

pub fn has_conflicting_tied_offerings(per_offering_versions: &[BTreeMap<i32, String>]) -> bool {
    if per_offering_versions.len() <= 1 {
        return false;
    }
    let mut bios_version: Option<&str> = None;
    let mut baseline: BTreeMap<i32, &str> = BTreeMap::new();
    let mut conflicted: BTreeSet<i32> = BTreeSet::new();
    for offering in per_offering_versions {
        if let Some(bios) = offering.get(&23) {
            match bios_version {
                None => bios_version = Some(bios),
                Some(previous) if compare_versions(previous, bios) != 0 => return true,
                _ => {}
            }
        }
        for (id, version) in offering {
            if *id <= 0 || *id == 23 {
                continue;
            }
            match baseline.get(id) {
                None => {
                    baseline.insert(*id, version);
                }
                Some(first) if compare_versions(first, version) != 0 => {
                    conflicted.insert(*id);
                }
                _ => {}
            }
        }
    }
    conflicted.len() > 1
}

// ---------------------------------------------------------------------------------------
// Support catalog classification and normalization
// ---------------------------------------------------------------------------------------

pub fn normalize_identity(value: &str) -> String {
    value
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .map(|ch| ch.to_ascii_uppercase())
        .collect()
}

pub fn processor_identity_tokens(value: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for raw in value.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '-')) {
        let trimmed = raw.trim_matches('-');
        if trimmed.len() < 4 {
            continue;
        }
        let bytes = trimmed.as_bytes();
        if !bytes.first().is_some_and(u8::is_ascii_alphanumeric)
            || !bytes.last().is_some_and(u8::is_ascii_alphanumeric)
        {
            continue;
        }
        // \b[A-Za-z0-9]*\d[A-Za-z0-9-]{2,}\b: a digit with at least two allowed chars after it.
        if !(0..bytes.len()).any(|index| bytes[index].is_ascii_digit() && index + 3 <= bytes.len()) {
            continue;
        }
        let normalized = normalize_identity(trimmed);
        if normalized.len() >= 4
            && normalized.chars().any(|ch| ch.is_ascii_alphabetic())
            && normalized.chars().any(|ch| ch.is_ascii_digit())
            && !tokens.contains(&normalized)
        {
            tokens.push(normalized);
        }
    }
    tokens
}

fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn mentions_memory(description: &str, memory_gb: i32) -> bool {
    if memory_gb <= 0 {
        return false;
    }
    let needle = memory_gb.to_string();
    let lowercase = description.to_ascii_lowercase();
    let bytes = lowercase.as_bytes();
    let mut start = 0usize;
    while let Some(offset) = lowercase[start..].find(&needle) {
        let position = start + offset;
        let end = position + needle.len();
        let before_ok = position == 0 || !is_word_byte(bytes[position - 1]);
        if before_ok {
            let mut after = end;
            while after < bytes.len() && bytes[after].is_ascii_whitespace() {
                after += 1;
            }
            if after + 2 <= bytes.len()
                && &bytes[after..after + 2] == b"gb"
                && (after + 2 == bytes.len() || !is_word_byte(bytes[after + 2]))
            {
                return true;
            }
        }
        start = end;
    }
    false
}

pub fn score_product(product: &SupportProduct, machine: &MachineIdentity) -> i32 {
    let product_text = normalize_identity(&product.description);
    let mut score = 0i32;
    for identifier in &machine.identifiers {
        let normalized = normalize_identity(identifier);
        if normalized.len() >= 4 && product_text.contains(&normalized) {
            let hardware_code = !identifier.chars().any(char::is_whitespace)
                && (identifier.contains('-') || identifier.chars().any(|ch| ch.is_ascii_digit()));
            let candidate = (if hardware_code { 100 } else { 70 }) + normalized.len().min(20) as i32;
            score = score.max(candidate);
        }
    }
    if score < 70 {
        return 0;
    }
    for token in processor_identity_tokens(&machine.processor_name) {
        if product_text.contains(&token) {
            score += 30;
        }
    }
    if mentions_memory(&product.description, machine.memory_gb) {
        score += 5;
    }
    score
}

/// Verified shortcut for the development machine (MagicBook Pro 14 2026 Ultra X7-358H).
pub fn known_support_offerings(machine: &MachineIdentity) -> Vec<String> {
    let mut identifiers: BTreeSet<String> = machine
        .identifiers
        .iter()
        .map(|value| normalize_identity(value))
        .collect();
    identifiers.insert(normalize_identity(&machine.device_name));
    let matches_machine =
        identifiers.contains("ZQCP") || identifiers.contains("ZHUQUEC");
    if matches_machine
        && processor_identity_tokens(&machine.processor_name)
            .iter()
            .any(|token| token == "358H")
    {
        vec!["OFFE00461151".to_string()]
    } else {
        Vec::new()
    }
}

pub fn select_support_offerings(
    products: &[SupportProduct],
    machine: &MachineIdentity,
) -> Vec<String> {
    let mut scored: Vec<(i32, &SupportProduct)> = products
        .iter()
        .map(|product| (score_product(product, machine), product))
        .filter(|(score, _)| *score >= 100)
        .collect();
    scored.sort_by(|left, right| right.0.cmp(&left.0));
    let Some((best, _)) = scored.first().copied() else {
        return Vec::new();
    };
    if best < 130
        && scored.iter().filter(|(score, _)| *score == best).count() > 1
        && !processor_identity_tokens(&machine.processor_name).is_empty()
    {
        return Vec::new();
    }
    let mut result: Vec<String> = Vec::new();
    for (score, product) in scored {
        if score == best
            && !product.offering_code.trim().is_empty()
            && !result
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&product.offering_code))
        {
            result.push(product.offering_code.clone());
        }
    }
    result
}

/// FNV-1a based stable id for packages without a known component mapping.
pub fn stable_support_component_id(value: &str) -> i32 {
    let mut hash: u32 = 2166136261;
    for ch in value.chars() {
        let upper = ch.to_uppercase().next().unwrap_or(ch);
        let mut buffer = [0u16; 2];
        for unit in upper.encode_utf16(&mut buffer) {
            hash = (hash ^ (*unit as u32)).wrapping_mul(16777619);
        }
    }
    1000 + (hash % 1_000_000) as i32
}

pub fn support_component_id(title: &str, category: &str) -> i32 {
    let lower = title.to_ascii_lowercase();
    let has = |needle: &str| lower.contains(&needle.to_ascii_lowercase());
    if has("Camera") {
        return 76;
    }
    if has("ISST") {
        return 65;
    }
    if has("IntelME") {
        return 2;
    }
    if has("Monitor") {
        return 41;
    }
    if has("MEP") {
        return 78;
    }
    if has("SerialIO") {
        return 4;
    }
    if has("VHID") {
        return 88;
    }
    if has("DPTF") {
        return 6;
    }
    if has("PPM") {
        return 55;
    }
    if has("TXT") {
        return 56;
    }
    if has("NPU") {
        return 74;
    }
    if has("NFC") {
        return 52;
    }
    if has("iPMT") {
        return 73;
    }
    if has("VDisplay") {
        return 87;
    }
    if has("WDT") {
        return 12;
    }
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

/// Picks the most detailed dotted number from a title, else the last long number, else the
/// trimmed value.
pub fn normalize_support_version(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut dotted: Vec<(usize, usize, usize)> = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        if !bytes[index].is_ascii_digit() {
            index += 1;
            continue;
        }
        let start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        let mut dots = 0usize;
        let mut end = index;
        loop {
            if index < bytes.len() && bytes[index] == b'.' {
                let mut next = index + 1;
                if next < bytes.len() && bytes[next].is_ascii_digit() {
                    while next < bytes.len() && bytes[next].is_ascii_digit() {
                        next += 1;
                    }
                    dots += 1;
                    end = next;
                    index = next;
                    continue;
                }
            }
            break;
        }
        if dots > 0 {
            dotted.push((start, end, dots));
        }
    }
    if let Some((start, end, _)) = dotted
        .iter()
        .copied()
        .max_by_key(|&(start, _, dots)| (dots, std::cmp::Reverse(start)))
    {
        return value[start..end].to_string();
    }

    let mut last_long: Option<(usize, usize)> = None;
    let mut index = 0usize;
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
            last_long = Some((start, index));
        }
    }
    match last_long {
        Some((start, end)) => value[start..end].to_string(),
        None => value.trim().to_string(),
    }
}

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i32, month: i32) -> i32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

fn format_date(year: i32, month: i32, day: i32) -> Option<String> {
    if !(1..=9999).contains(&year) || !(1..=12).contains(&month) {
        return None;
    }
    if !(1..=days_in_month(year, month)).contains(&day) {
        return None;
    }
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

/// Normalizes the release date to `yyyy-MM-dd`; returns `None` when unparseable.
pub fn normalize_release_date(value: Option<&str>) -> Option<String> {
    let text = value?.trim();
    if text.is_empty() {
        return None;
    }
    let date_part = text
        .split(|ch: char| ch == 'T' || ch == 't' || ch.is_whitespace())
        .next()
        .unwrap_or("");
    if date_part.len() == 8 && date_part.bytes().all(|byte| byte.is_ascii_digit()) {
        let year = date_part[0..4].parse::<i32>().ok()?;
        let month = date_part[4..6].parse::<i32>().ok()?;
        let day = date_part[6..8].parse::<i32>().ok()?;
        return format_date(year, month, day);
    }
    let separator = if date_part.contains('-') {
        '-'
    } else if date_part.contains('/') {
        '/'
    } else {
        return None;
    };
    let parts: Vec<&str> = date_part.split(separator).collect();
    if parts.len() != 3 {
        return None;
    }
    let numbers: Option<Vec<i32>> = parts
        .iter()
        .map(|part| {
            if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
                None
            } else {
                part.parse::<i32>().ok()
            }
        })
        .collect();
    let numbers = numbers?;
    if parts[0].len() == 4 {
        format_date(numbers[0], numbers[1], numbers[2])
    } else if parts[2].len() == 4 {
        // Invariant culture accepts M/d/yyyy.
        format_date(numbers[2], numbers[0], numbers[1])
    } else {
        None
    }
}

fn strip_trailing_firmware(value: &str) -> String {
    let trimmed = value.trim_end();
    const SUFFIX: &str = "Firmware";
    if trimmed.len() < SUFFIX.len() {
        return value.to_string();
    }
    let start = trimmed.len() - SUFFIX.len();
    if !trimmed
        .get(start..)
        .is_some_and(|tail| tail.eq_ignore_ascii_case(SUFFIX))
    {
        return value.to_string();
    }
    let mut end = start;
    while let Some(ch) = trimmed[..end].chars().next_back() {
        if ch == '_' || ch.is_whitespace() {
            end -= ch.len_utf8();
        } else {
            break;
        }
    }
    trimmed[..end].to_string()
}

fn strip_trailing_version(value: &str, version: &str) -> String {
    let trimmed = value.trim_end();
    if version.is_empty() || trimmed.len() < version.len() {
        return value.to_string();
    }
    let start = trimmed.len() - version.len();
    if !trimmed.is_char_boundary(start)
        || !trimmed[start..].eq_ignore_ascii_case(version)
    {
        return value.to_string();
    }
    let mut end = start;
    while let Some(ch) = trimmed[..end].chars().next_back() {
        if ch == '_' || ch.is_whitespace() {
            end -= ch.len_utf8();
        } else {
            break;
        }
    }
    trimmed[..end].to_string()
}

pub fn normalize_support_title(title: &str, version: &str) -> String {
    let mut normalized = strip_trailing_firmware(title);
    normalized = normalized.trim_matches(|ch| ch == ' ' || ch == '_').to_string();
    if !version.trim().is_empty() {
        normalized = strip_trailing_version(&normalized, version);
        normalized = normalized.trim_matches(|ch| ch == ' ' || ch == '_').to_string();
    }
    normalized
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CatalogItem {
    pub id: i32,
    pub name: &'static str,
    pub display_name: &'static str,
    pub app_name: Option<&'static str>,
}

pub const COMPONENT_CATALOG: &[CatalogItem] = &[
    CatalogItem { id: 1, name: "Chipset", display_name: "Chipset", app_name: None },
    CatalogItem { id: 2, name: "ME", display_name: "Intel Management Engine", app_name: None },
    CatalogItem { id: 3, name: "Graphics", display_name: "Graphics", app_name: None },
    CatalogItem { id: 4, name: "SerialIO", display_name: "Serial IO", app_name: None },
    CatalogItem { id: 6, name: "DPTF", display_name: "Platform framework", app_name: None },
    CatalogItem { id: 12, name: "WDT", display_name: "Watchdog", app_name: None },
    CatalogItem { id: 14, name: "Audio", display_name: "Audio", app_name: None },
    CatalogItem { id: 15, name: "WiFi", display_name: "Wi-Fi", app_name: None },
    CatalogItem { id: 16, name: "BT", display_name: "Bluetooth", app_name: None },
    CatalogItem { id: 18, name: "EgisFingerPrint", display_name: "Fingerprint", app_name: None },
    CatalogItem { id: 23, name: "BIOS", display_name: "BIOS", app_name: None },
    CatalogItem { id: 41, name: "Monitor", display_name: "Monitor", app_name: None },
    CatalogItem { id: 52, name: "NFC", display_name: "NFC", app_name: None },
    CatalogItem { id: 55, name: "PPM", display_name: "Intel PPM", app_name: None },
    CatalogItem { id: 56, name: "TXT", display_name: "Intel TXT", app_name: None },
    CatalogItem { id: 65, name: "ISST", display_name: "Intel Smart Sound", app_name: None },
    CatalogItem { id: 73, name: "iPMT", display_name: "Intel PMT", app_name: None },
    CatalogItem { id: 74, name: "NPU", display_name: "Intel NPU", app_name: None },
    CatalogItem { id: 76, name: "LuxvisionsCameraDrv", display_name: "Camera", app_name: Some("HonorCamera") },
    CatalogItem { id: 78, name: "MEP", display_name: "Windows Studio Effects", app_name: None },
    CatalogItem { id: 87, name: "VDisplay", display_name: "Virtual Display", app_name: None },
    CatalogItem { id: 88, name: "VHID", display_name: "Virtual HID", app_name: None },
];

/// Adds catalog placeholders (version "0") for components not detected locally.
pub fn add_missing_catalog_components(installed: &[DriverComponent]) -> Vec<DriverComponent> {
    let mut result = installed.to_vec();
    let installed_ids: BTreeSet<i32> = installed.iter().map(|component| component.id).collect();
    for item in COMPONENT_CATALOG {
        if !installed_ids.contains(&item.id) {
            let mut component = DriverComponent::new(item.id, item.name, item.display_name, "0", "");
            component.app_name = item.app_name.map(str::to_string);
            result.push(component);
        }
    }
    result
}

// ---------------------------------------------------------------------------------------
// Download URL validation and driver download staging
// ---------------------------------------------------------------------------------------

pub fn is_official_driver_host(host: &str) -> bool {
    OFFICIAL_DRIVER_DOMAINS
        .iter()
        .any(|domain| crate::is_host_within(host, domain))
}

fn path_extension(path: &str) -> Option<String> {
    let file_name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let dot = file_name.rfind('.')?;
    if dot == 0 || dot + 1 >= file_name.len() {
        return None;
    }
    Some(file_name[dot..].to_string())
}

/// Normalizes a platform download base URL: forces HTTPS, drops any explicit port (so the
/// default 443 is used), and expands a host directory URL to `/full/update.zip` for the
/// HONOR CDN hosts.
pub fn get_download_url(base_url: &str) -> Result<Url, DriverError> {
    let mut url =
        Url::parse(base_url).map_err(|error| DriverError::InvalidUrl(error.to_string()))?;
    url.set_scheme("https")
        .map_err(|_| DriverError::InvalidUrl("cannot switch driver URL to HTTPS".into()))?;
    url.set_port(None)
        .map_err(|_| DriverError::InvalidUrl("cannot clear driver URL port".into()))?;
    let path = url.path().to_string();
    if path_extension(&path).is_none() {
        let host = url.host_str().unwrap_or("");
        if crate::is_host_within(host, "hihonorcloud.com")
            || crate::is_host_within(host, "hihonorcdn.com")
        {
            url.set_path(&format!("{}/full/update.zip", path.trim_end_matches('/')));
        }
    }
    Ok(url)
}

/// HTTPS with the default port and an official HONOR host.
pub fn is_valid_driver_download_url(url: &Url) -> bool {
    url.scheme().eq_ignore_ascii_case("https")
        && url.port().is_none()
        && url.port_or_known_default() == Some(443)
        && url.host_str().is_some_and(is_official_driver_host)
}

pub fn validate_driver_download_url(url: &Url) -> Result<(), DriverError> {
    if !url.scheme().eq_ignore_ascii_case("https") || url.port().is_some() {
        return Err(DriverError::InvalidData(
            "driver package URL must use HTTPS on the default port".into(),
        ));
    }
    if !url.host_str().is_some_and(is_official_driver_host) {
        return Err(DriverError::InvalidData(
            "the driver package is not hosted on an HONOR server".into(),
        ));
    }
    Ok(())
}

pub fn safe_file_name(value: &str) -> String {
    let replaced: String = value
        .chars()
        .map(|ch| {
            if ch < ' ' || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                ch
            }
        })
        .collect();
    let trimmed = replaced.trim().to_string();
    if trimmed.is_empty() {
        "HONOR-driver".into()
    } else {
        trimmed
    }
}

/// `%LOCALAPPDATA%\HonorMagicBookHelper\DriverUpdates`
pub fn driver_update_root() -> PathBuf {
    crate::update::driver_update_root()
}

/// `<root>\<componentId>_<safeVersion>`
pub fn driver_staging_directory(root: &Path, component_id: i32, version: &str) -> PathBuf {
    root.join(format!("{component_id}_{}", safe_file_name(version)))
}

pub fn driver_package_directory(component_id: i32, version: &str) -> PathBuf {
    driver_staging_directory(&driver_update_root(), component_id, version)
}

fn package_extension_from_url(url: &Url) -> String {
    match path_extension(url.path()) {
        Some(extension) if !extension.trim().is_empty() && extension.len() <= 8 => extension,
        _ => ".download".into(),
    }
}

pub fn is_zip_package(path: &Path) -> bool {
    let mut header = [0u8; 4];
    File::open(path)
        .and_then(|mut file| file.read(&mut header))
        .map(|read| read >= 2 && &header[..2] == b"PK")
        .unwrap_or(false)
}

pub fn is_pe_executable(path: &Path) -> bool {
    let mut header = [0u8; 2];
    File::open(path)
        .and_then(|mut file| file.read(&mut header))
        .map(|read| read == 2 && &header == b"MZ")
        .unwrap_or(false)
}

/// Detects the real package type from magic bytes so standalone PEs become `.exe` and go
/// through Authenticode verification even when the URL omitted an extension.
pub fn detect_package_extension(path: &Path) -> Option<&'static str> {
    let mut header = [0u8; 2];
    let read = File::open(path)
        .and_then(|mut file| file.read(&mut header))
        .ok()?;
    if read == 2 && &header == b"MZ" {
        return Some(".exe");
    }
    if read == 2 && &header == b"PK" {
        return Some(".zip");
    }
    // MSI/OLE compound file signature shares no prefix with the two-byte probes above.
    let mut ole = [0u8; 4];
    let read_ole = File::open(path)
        .and_then(|mut file| file.read(&mut ole))
        .ok()?;
    if read_ole >= 4 && ole == [0xD0, 0xCF, 0x11, 0xE0] {
        return Some(".msi");
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriverAvailability {
    /// The server answered with something other than 404/410; the package is considered listed.
    Available,
    /// 404/410 or a URL outside the official hosts.
    Missing,
    /// The probe timed out or failed at the transport layer; keep the update visible.
    Unverified,
}

/// Whether a HEAD response means the package is definitely gone.
pub fn is_missing_package_status(status: u16) -> bool {
    matches!(status, 404 | 410)
}

/// HEAD availability probe with the 10 second timeout, rejecting a foreign initial or final
/// redirect host. Transport failures report [`DriverAvailability::Unverified`] so a transient
/// network problem does not hide an update.
pub fn check_driver_package_availability(update: &DriverUpdate) -> Result<DriverAvailability, DriverError> {
    let url = get_download_url(&update.download_base_url)?;
    if !is_valid_driver_download_url(&url) {
        return Ok(DriverAvailability::Missing);
    }
    let runtime = crate::build_runtime()?;
    runtime.block_on(async move {
        let client = proxy::direct_client_builder()
            .connect_timeout(AVAILABILITY_PROBE_TIMEOUT)
            .build()?;
        let future = async {
            let response = client.head(url).send().await?;
            let status = response.status().as_u16();
            let final_url = response.url().clone();
            Ok::<_, reqwest::Error>((status, final_url))
        };
        match tokio::time::timeout(AVAILABILITY_PROBE_TIMEOUT, future).await {
            Err(_) => Ok(DriverAvailability::Unverified),
            Ok(Err(_)) => Ok(DriverAvailability::Unverified),
            Ok(Ok((status, final_url))) => {
                if !is_valid_driver_download_url(&final_url) {
                    return Ok(DriverAvailability::Missing);
                }
                if is_missing_package_status(status) {
                    Ok(DriverAvailability::Missing)
                } else {
                    Ok(DriverAvailability::Available)
                }
            }
        }
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadedDriverPackage {
    pub directory: PathBuf,
    pub package_path: PathBuf,
    pub size: u64,
}

fn emit_download<P: FnMut(DriverDownloadProgress)>(
    progress: &mut Option<P>,
    value: DriverDownloadProgress,
) {
    if let Some(callback) = progress.as_mut() {
        callback(value);
    }
}

async fn download_driver_async<P: FnMut(DriverDownloadProgress)>(
    update: &DriverUpdate,
    url: Url,
    directory: PathBuf,
    original_extension: String,
    progress: &mut Option<P>,
) -> Result<DownloadedDriverPackage, DriverError> {
    let total_deadline = Instant::now() + HTTP_TOTAL_TIMEOUT;
    let client = proxy::direct_client_builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .no_gzip()
        .no_deflate()
        .build()?;

    let response = tokio::time::timeout(CONNECT_TIMEOUT, client.get(url.clone()).send())
        .await
        .map_err(|_| DriverError::Timeout)?
        .map_err(DriverError::Network)?;

    let status = response.status();
    if status == reqwest::StatusCode::NOT_FOUND || status == reqwest::StatusCode::GONE {
        return Err(DriverError::InvalidData(
            "the driver file is no longer available on the HONOR server".into(),
        ));
    }
    if !status.is_success() {
        return Err(DriverError::HttpStatus(status.as_u16()));
    }
    validate_driver_download_url(response.url())?;

    let mut response = response;
    let total = response
        .content_length()
        .or_else(|| (update.size > 0).then_some(update.size as u64));

    let partial_path = directory.join(format!("package{original_extension}.part"));
    let mut file = File::create(&partial_path)?;
    let mut written: u64 = 0;
    let mut last_reported: i64 = -1;
    emit_download(
        progress,
        DriverDownloadProgress {
            phase: DriverDownloadPhase::Downloading,
            bytes_written: 0,
            total_bytes: total,
        },
    );

    loop {
        let Some(remaining) = total_deadline
            .checked_duration_since(Instant::now())
            .filter(|remaining| !remaining.is_zero())
        else {
            return Err(DriverError::Timeout);
        };
        let wait = DOWNLOAD_STALL_TIMEOUT.min(remaining);
        let chunk = match tokio::time::timeout(wait, response.chunk()).await {
            Ok(Ok(Some(chunk))) => chunk,
            Ok(Ok(None)) => break,
            Ok(Err(error)) => return Err(DriverError::Network(error)),
            Err(_) => return Err(DriverError::Timeout),
        };
        file.write_all(&chunk)?;
        written += chunk.len() as u64;
        if last_reported < 0
            || written - last_reported as u64 >= 262_144
            || total.is_some_and(|total| written >= total)
        {
            last_reported = written as i64;
            emit_download(
                progress,
                DriverDownloadProgress {
                    phase: DriverDownloadPhase::Downloading,
                    bytes_written: written,
                    total_bytes: total,
                },
            );
        }
    }
    drop(file);

    if total.is_some_and(|total| total > 0 && written != total)
        || (update.size > 0 && written != update.size as u64)
    {
        return Err(DriverError::InvalidData(
            "the driver download was incomplete: the file size does not match".into(),
        ));
    }

    emit_download(
        progress,
        DriverDownloadProgress {
            phase: DriverDownloadPhase::Verifying,
            bytes_written: written,
            total_bytes: total.or(Some(written)),
        },
    );

    if let Some(expected) = update.sha256.as_deref() {
        if !expected.trim().is_empty() {
            let actual = crate::update::sha256_file_hex(&partial_path)?;
            if !actual.eq_ignore_ascii_case(expected) {
                return Err(DriverError::InvalidData(
                    "the driver package checksum does not match".into(),
                ));
            }
        }
    }

    let resolved_extension = detect_package_extension(&partial_path)
        .map(str::to_string)
        .unwrap_or(original_extension);
    let final_path = directory.join(format!("package{resolved_extension}"));
    if final_path.exists() {
        let _ = fs::remove_file(&final_path);
    }
    fs::rename(&partial_path, &final_path)?;

    Ok(DownloadedDriverPackage {
        directory,
        package_path: final_path,
        size: written,
    })
}

/// Downloads a driver package into
/// `%LOCALAPPDATA%\HonorMagicBookHelper\DriverUpdates\<componentId>_<version>`, verifies the
/// size and optional SHA-256, and normalizes the extension. Signature verification,
/// extraction and saving to a user-chosen path are left to the caller.
pub fn download_driver_package<P: FnMut(DriverDownloadProgress)>(
    update: &DriverUpdate,
    mut progress: Option<P>,
) -> Result<DownloadedDriverPackage, DriverError> {
    let url = get_download_url(&update.download_base_url)?;
    validate_driver_download_url(&url)?;
    let root = driver_update_root();
    let directory = driver_staging_directory(&root, update.component.id, &update.version);
    if directory.exists() {
        let _ = fs::remove_dir_all(&directory);
    }
    fs::create_dir_all(&directory)?;
    let original_extension = package_extension_from_url(&url);
    let runtime = crate::build_runtime()?;
    let result = runtime.block_on(download_driver_async(
        update,
        url,
        directory.clone(),
        original_extension,
        &mut progress,
    ));
    if result.is_err() {
        let _ = fs::remove_dir_all(&directory);
    }
    result
}

// ---------------------------------------------------------------------------------------
// Safe ZIP extraction (DriverArchive.cs)
// ---------------------------------------------------------------------------------------

pub const MAX_ARCHIVE_ENTRIES: usize = 20_000;
pub const MAX_TOTAL_EXTRACT_BYTES: u64 = 8 * 1024 * 1024 * 1024;
pub const MAX_ENTRY_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub const MAX_NESTED_ARCHIVES: usize = 128;
pub const MAX_NESTED_DEPTH: usize = 4;

/// Shared budget across an outer archive and all nested archives unpacked from it, so nested
/// zips cannot each reset the total byte or entry allowance.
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
            MAX_TOTAL_EXTRACT_BYTES,
            MAX_ARCHIVE_ENTRIES,
            MAX_NESTED_ARCHIVES,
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

    pub fn consume_archive(&mut self) -> Result<(), DriverError> {
        self.archives += 1;
        if self.archives > self.max_archives {
            return Err(DriverError::InvalidData(
                "the driver archive contains too many nested archives".into(),
            ));
        }
        Ok(())
    }

    pub fn consume_entry(&mut self) -> Result<(), DriverError> {
        self.entries += 1;
        if self.entries > self.max_entries {
            return Err(DriverError::InvalidData(
                "the driver archive contains too many files".into(),
            ));
        }
        Ok(())
    }

    pub fn consume_bytes(&mut self, bytes: u64) -> Result<(), DriverError> {
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        if self.total_bytes > self.max_total_bytes {
            return Err(DriverError::InvalidData(
                "the driver archive is too large to extract".into(),
            ));
        }
        Ok(())
    }
}

/// C# `DriverArchive.IsUnsafeEntryAttributes`: Unix symlink type bits or the Windows
/// reparse-point attribute.
pub fn is_unsafe_entry_attributes(external_attributes: u32) -> bool {
    const UNIX_FILE_TYPE_MASK: u32 = 0xF000;
    const UNIX_SYMLINK_TYPE: u32 = 0xA000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    let unix_mode = (external_attributes >> 16) & UNIX_FILE_TYPE_MASK;
    unix_mode == UNIX_SYMLINK_TYPE || (external_attributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

fn metadata_is_reparse(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

fn path_is_reparse(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|metadata| metadata_is_reparse(&metadata))
        .unwrap_or(false)
}

fn full_path_lexical(path: &Path) -> Result<PathBuf, io::Error> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                // Popping the root is a no-op, matching Path.GetFullPath on an absolute path.
                normalized.pop();
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    Ok(normalized)
}

fn path_key(path: &Path) -> String {
    let separator = std::path::MAIN_SEPARATOR;
    let mut text = path.to_string_lossy().replace('/', separator.to_string().as_str());
    while text.len() > 1
        && text.ends_with(separator)
        && !(text.len() == 3 && text.as_bytes()[1] == b':')
    {
        text.pop();
    }
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

fn path_is_within_root(root: &Path, target: &Path) -> bool {
    let root_key = path_key(root);
    let target_key = path_key(target);
    let separator = std::path::MAIN_SEPARATOR;
    let prefix = if root_key.ends_with(separator) {
        root_key.clone()
    } else {
        format!("{root_key}{separator}")
    };
    target_key.len() > root_key.len() && target_key.starts_with(&prefix)
}

/// Refuses a root or any existing path segment that is a symlink/reparse point, and rejects
/// targets outside the root. Filenames that merely start with `..` (for example
/// `..notes.txt`) are legitimate names and accepted.
pub fn ensure_no_reparse_points(root_directory: &Path, target_path: &Path) -> Result<(), DriverError> {
    let root = full_path_lexical(root_directory)?;
    let target = full_path_lexical(target_path)?;
    if root.exists() && path_is_reparse(&root) {
        return Err(DriverError::InvalidData(
            "the extraction folder is a reparse point and cannot be used".into(),
        ));
    }
    if path_key(&root) == path_key(&target) {
        return Ok(());
    }
    if !path_is_within_root(&root, &target) {
        return Err(DriverError::InvalidData(
            "the driver archive contains an unsafe path".into(),
        ));
    }
    let relative = match target.strip_prefix(&root) {
        Ok(relative) => relative.to_path_buf(),
        Err(_) => {
            return Err(DriverError::InvalidData(
                "the driver archive contains an unsafe path".into(),
            ))
        }
    };
    let mut current = root;
    for component in relative.components() {
        match component {
            Component::Normal(segment) => current.push(segment),
            Component::ParentDir => {
                return Err(DriverError::InvalidData(
                    "the driver archive contains an unsafe path".into(),
                ))
            }
            Component::CurDir => continue,
            Component::Prefix(_) | Component::RootDir => {
                return Err(DriverError::InvalidData(
                    "the driver archive contains an unsafe path".into(),
                ))
            }
        }
        if path_is_reparse(&current) {
            return Err(DriverError::InvalidData(
                "the driver archive contains an unsafe path".into(),
            ));
        }
    }
    Ok(())
}

fn entry_relative_components(name: &str) -> Result<Vec<String>, DriverError> {
    let unsafe_path =
        || DriverError::InvalidData("the driver archive contains an unsafe path".into());
    if name.is_empty() || name.contains('\0') {
        return Err(unsafe_path());
    }
    let normalized = name.replace('\\', "/");
    if normalized.starts_with('/') {
        return Err(unsafe_path());
    }
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(unsafe_path());
    }
    let mut stack: Vec<String> = Vec::new();
    for part in normalized.split('/') {
        match part {
            "" | "." => continue,
            ".." => {
                if stack.pop().is_none() {
                    return Err(unsafe_path());
                }
            }
            _ => {
                if part.contains(':') {
                    return Err(unsafe_path());
                }
                stack.push(part.to_string());
            }
        }
    }
    if stack.is_empty() {
        return Err(unsafe_path());
    }
    Ok(stack)
}

fn read_u16(data: &[u8], offset: usize) -> Option<u16> {
    let bytes = data.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn read_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_u64(data: &[u8], offset: usize) -> Option<u64> {
    let bytes = data.get(offset..offset.checked_add(8)?)?;
    Some(u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]))
}

/// Reads raw external attributes from the central directory, in entry order.
///
/// The `zip` crate exposes only a normalized `unix_mode()` and drops the Windows reparse
/// point bit, so the raw field is read here to apply the same check as the C# extractor.
fn read_external_attributes(archive_path: &Path) -> Result<Vec<u32>, DriverError> {
    let invalid = |message: &str| DriverError::InvalidData(message.to_string());
    let mut file = File::open(archive_path)?;
    let length = file.metadata()?.len();
    if length < 22 {
        return Err(invalid("invalid zip archive"));
    }
    let tail_length = length.min(22 + 65_535) as usize;
    file.seek(SeekFrom::Start(length - tail_length as u64))?;
    let mut tail = vec![0u8; tail_length];
    file.read_exact(&mut tail)?;
    let eocd = (0..=tail_length.saturating_sub(22))
        .rev()
        .find(|&index| read_u32(&tail, index) == Some(0x0605_4b50))
        .ok_or_else(|| invalid("invalid zip archive: missing end of central directory"))?;
    let disk = read_u16(&tail, eocd + 4).ok_or_else(|| invalid("invalid zip archive"))?;
    let cd_disk = read_u16(&tail, eocd + 6).ok_or_else(|| invalid("invalid zip archive"))?;
    if disk != 0 || cd_disk != 0 {
        return Err(invalid("multi-disk zip archives are not supported"));
    }
    let entries_disk = read_u16(&tail, eocd + 8).ok_or_else(|| invalid("invalid zip archive"))? as u64;
    let entries_total = read_u16(&tail, eocd + 10).ok_or_else(|| invalid("invalid zip archive"))? as u64;
    let cd_size = read_u32(&tail, eocd + 12).ok_or_else(|| invalid("invalid zip archive"))? as u64;
    let cd_offset = read_u32(&tail, eocd + 16).ok_or_else(|| invalid("invalid zip archive"))? as u64;

    let (entry_count, cd_offset) =
        if entries_total == 0xFFFF || entries_disk == 0xFFFF || cd_size == 0xFFFF_FFFF || cd_offset == 0xFFFF_FFFF {
            if eocd < 20 {
                return Err(invalid("invalid ZIP64 archive"));
            }
            let locator = eocd - 20;
            if read_u32(&tail, locator) != Some(0x0706_4b50) {
                return Err(invalid("invalid ZIP64 archive locator"));
            }
            let zip64_offset = read_u64(&tail, locator + 8).ok_or_else(|| invalid("invalid ZIP64 archive"))?;
            file.seek(SeekFrom::Start(zip64_offset))?;
            let mut record = [0u8; 56];
            file.read_exact(&mut record)?;
            if read_u32(&record, 0) != Some(0x0606_4b50) {
                return Err(invalid("invalid ZIP64 archive record"));
            }
            let entries = read_u64(&record, 32).ok_or_else(|| invalid("invalid ZIP64 archive"))?;
            let offset = read_u64(&record, 48).ok_or_else(|| invalid("invalid ZIP64 archive"))?;
            (entries, offset)
        } else {
            (entries_total, cd_offset)
        };

    if entry_count > MAX_ARCHIVE_ENTRIES as u64 {
        return Err(invalid("the driver archive contains too many files"));
    }
    file.seek(SeekFrom::Start(cd_offset))?;
    let mut attributes = Vec::with_capacity(entry_count as usize);
    let mut header = [0u8; 46];
    for _ in 0..entry_count {
        file.read_exact(&mut header)?;
        if read_u32(&header, 0) != Some(0x0201_4b50) {
            return Err(invalid("invalid zip central directory entry"));
        }
        attributes.push(read_u32(&header, 38).ok_or_else(|| invalid("invalid zip archive"))?);
        let name_length = read_u16(&header, 28).ok_or_else(|| invalid("invalid zip archive"))? as i64;
        let extra_length = read_u16(&header, 30).ok_or_else(|| invalid("invalid zip archive"))? as i64;
        let comment_length = read_u16(&header, 32).ok_or_else(|| invalid("invalid zip archive"))? as i64;
        file.seek(SeekFrom::Current(name_length + extra_length + comment_length))?;
    }
    Ok(attributes)
}

/// Extracts with default budgets.
pub fn extract_archive(archive_path: &Path, destination_directory: &Path) -> Result<(), DriverError> {
    let mut budget = ExtractionBudget::new();
    extract_archive_with_budget(archive_path, destination_directory, &mut budget)
}

/// Extracts a zip into a directory created by the application, enforcing path safety,
/// symlink refusal, no-overwrite (`create_new`) and the shared size/entry budget.
pub fn extract_archive_with_budget(
    archive_path: &Path,
    destination_directory: &Path,
    budget: &mut ExtractionBudget,
) -> Result<(), DriverError> {
    let invalid = |message: &str| DriverError::InvalidData(message.to_string());
    budget.consume_archive()?;
    fs::create_dir_all(destination_directory)?;
    let root = full_path_lexical(destination_directory)?;
    ensure_no_reparse_points(&root, &root)?;

    let attributes = read_external_attributes(archive_path)?;
    let file = File::open(archive_path)?;
    let mut archive = ZipArchive::new(file)
        .map_err(|error| DriverError::InvalidData(format!("invalid zip archive: {error}")))?;
    let entry_count = archive.len();
    if entry_count > MAX_ARCHIVE_ENTRIES {
        return Err(invalid("the driver archive contains too many files"));
    }
    if attributes.len() != entry_count {
        return Err(invalid("invalid zip archive: central directory mismatch"));
    }

    let mut buffer = vec![0u8; 81920];
    for index in 0..entry_count {
        budget.consume_entry()?;
        // Checked before any file is created.
        if is_unsafe_entry_attributes(attributes[index]) {
            return Err(invalid("the driver archive contains an unsafe symbolic link"));
        }

        let mut entry = archive.by_index(index).map_err(|error| {
            DriverError::InvalidData(format!("invalid zip entry: {error}"))
        })?;
        let entry_name = entry.name().to_string();
        let declared_size = entry.size();
        if declared_size > MAX_ENTRY_BYTES {
            return Err(invalid("the driver archive contains an oversized file"));
        }
        let relative = entry_relative_components(&entry_name)?;
        let mut destination_path = root.clone();
        for segment in &relative {
            destination_path.push(segment);
        }
        if !path_is_within_root(&root, &destination_path) {
            return Err(invalid("the driver archive contains an unsafe path"));
        }
        ensure_no_reparse_points(&root, &destination_path)?;

        let is_directory = entry.is_dir() || entry_name.ends_with('\\');
        if is_directory {
            fs::create_dir_all(&destination_path)?;
            ensure_no_reparse_points(&root, &destination_path)?;
            continue;
        }

        let Some(parent_directory) = destination_path.parent() else {
            return Err(invalid("the driver archive contains an unsafe path"));
        };
        fs::create_dir_all(parent_directory)?;
        ensure_no_reparse_points(&root, parent_directory)?;

        // CreateNew refuses to overwrite an existing file or follow a planted target.
        let mut destination = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&destination_path)?;
        let mut entry_bytes: u64 = 0;
        loop {
            let read = entry
                .read(&mut buffer)
                .map_err(|error| DriverError::InvalidData(format!("could not read zip entry: {error}")))?;
            if read == 0 {
                break;
            }
            entry_bytes = entry_bytes.saturating_add(read as u64);
            if entry_bytes > MAX_ENTRY_BYTES {
                return Err(invalid("the driver archive contains an oversized file"));
            }
            budget.consume_bytes(read as u64)?;
            destination.write_all(&buffer[..read])?;
        }
    }
    Ok(())
}

fn collect_zip_files(directory: &Path, output: &mut Vec<PathBuf>) -> Result<(), DriverError> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(DriverError::Io(error)),
    };
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)?;
        if metadata_is_reparse(&metadata) {
            continue;
        }
        if metadata.is_dir() {
            collect_zip_files(&path, output)?;
        } else if metadata.is_file()
            && path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("zip"))
        {
            output.push(path);
        }
    }
    Ok(())
}

/// Extracts `*.zip` files found under `root_directory` into sibling directories named after
/// the archive stem, up to `MAX_NESTED_DEPTH` rounds and with the shared budget.
pub fn extract_nested_archives_safely(
    root_directory: &Path,
    budget: &mut ExtractionBudget,
) -> Result<(), DriverError> {
    let mut extracted: BTreeSet<String> = BTreeSet::new();
    for _ in 0..MAX_NESTED_DEPTH {
        let mut archives = Vec::new();
        collect_zip_files(root_directory, &mut archives)?;
        archives.sort();
        let mut fresh = Vec::new();
        for archive in archives {
            let full = full_path_lexical(&archive)?;
            let key = path_key(&full).to_lowercase();
            if extracted.insert(key) {
                fresh.push(full);
            }
        }
        if fresh.is_empty() {
            return Ok(());
        }
        for archive in fresh {
            let destination = archive
                .parent()
                .unwrap_or(root_directory)
                .join(archive.file_stem().and_then(|stem| stem.to_str()).unwrap_or("archive"));
            fs::create_dir_all(&destination)?;
            extract_archive_with_budget(&archive, &destination, budget)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------
// pnputil transfer commands and result files
// ---------------------------------------------------------------------------------------

pub const EXPORT_ARGUMENT: &str = "--export-drivers";
pub const IMPORT_ARGUMENT: &str = "--import-drivers";
pub const REBOOT_REQUIRED_EXIT_CODE: i32 = 3010;
pub const PNPUTIL_TIMEOUT: Duration = Duration::from_secs(10 * 60);
pub const SYSTEM_SID: &str = "S-1-5-18";
pub const ADMINISTRATORS_SID: &str = "S-1-5-32-544";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DriverTransferResult {
    #[serde(rename = "Succeeded", alias = "succeeded")]
    pub succeeded: bool,
    #[serde(rename = "PackageCount", alias = "packageCount")]
    pub package_count: i32,
    #[serde(rename = "RebootRequired", alias = "rebootRequired")]
    pub reboot_required: bool,
    #[serde(rename = "Error", alias = "error", default)]
    pub error: Option<String>,
    #[serde(rename = "WrittenAtUtc", alias = "writtenAtUtc", default)]
    pub written_at_utc: Option<String>,
}

impl DriverTransferResult {
    pub fn written_at_nanos(&self) -> Option<i128> {
        self.written_at_utc
            .as_deref()
            .and_then(parse_utc_timestamp_nanos)
    }
}

pub fn parse_transfer_result_json(bytes: &[u8]) -> Result<DriverTransferResult, DriverError> {
    serde_json::from_slice(bytes)
        .map_err(|error| DriverError::InvalidData(format!("invalid driver transfer result: {error}")))
}

pub fn is_valid_run_id(run_id: &str) -> bool {
    run_id.len() == 32 && run_id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Result JSON file in `directory`: `driver-transfer-<runId>.json` for a valid run id, else
/// the un-elevated fallback `driver-transfer.json`.
pub fn transfer_result_file(directory: &Path, run_id: Option<&str>) -> PathBuf {
    match run_id.filter(|id| is_valid_run_id(id)) {
        Some(id) => directory.join(format!("driver-transfer-{id}.json")),
        None => directory.join("driver-transfer.json"),
    }
}

pub fn program_data_result_directory() -> PathBuf {
    let program_data = std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    program_data.join("HonorMagicBookHelper")
}

/// Only Administrators (S-1-5-32-544) and LOCAL SYSTEM (S-1-5-18) are trusted owners.
pub fn is_trusted_owner_sid_string(sid: &str) -> bool {
    sid.eq_ignore_ascii_case(ADMINISTRATORS_SID) || sid.eq_ignore_ascii_case(SYSTEM_SID)
}

/// Guard against PID reuse in the cross-process transfer lock: a recycled PID starts well
/// after the lock was written, so only start times within two minutes count as the same run.
pub fn is_transfer_lock_active(
    process_id: u32,
    started_at_utc_nanos: i128,
    live_start_utc_nanos: Option<i128>,
) -> bool {
    if process_id == 0 {
        return false;
    }
    let Some(live_start) = live_start_utc_nanos else {
        return false;
    };
    let window = i128::from(2 * 60) * 1_000_000_000;
    (live_start - started_at_utc_nanos).abs() < window
}

/// Mirrors `DriverTransferService.ShouldAcceptResult`. Stale timestamps and a forged success
/// payload conflicting with a failing exit code are rejected.
pub fn should_accept_result(
    result: Option<&DriverTransferResult>,
    process_exit_code: i32,
    started_at_utc_nanos: i128,
) -> bool {
    let Some(result) = result else {
        return false;
    };
    let Some(written_at) = result.written_at_nanos() else {
        return false;
    };
    if written_at < started_at_utc_nanos {
        return false;
    }
    !(result.succeeded && process_exit_code != 0)
}

fn parse_fixed_digits(bytes: &[u8]) -> Option<i64> {
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let mut value = 0i64;
    for byte in bytes {
        value = value.checked_mul(10)?.checked_add(i64::from(byte - b'0'))?;
    }
    Some(value)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let adjusted_month = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * adjusted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// Parses the ISO-8601 UTC timestamps emitted by `DateTime.UtcNow` / `UtcDateTime` JSON
/// serialization into nanoseconds since the Unix epoch. Returns `None` for malformed dates.
pub fn parse_utc_timestamp_nanos(text: &str) -> Option<i128> {
    let text = text.trim();
    if text.len() < 19 {
        return None;
    }
    let bytes = text.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' || !matches!(bytes[10], b'T' | b't' | b' ') {
        return None;
    }
    if bytes[13] != b':' || bytes[16] != b':' {
        return None;
    }
    let year = parse_fixed_digits(&bytes[0..4])?;
    let month = parse_fixed_digits(&bytes[5..7])?;
    let day = parse_fixed_digits(&bytes[8..10])?;
    let hour = parse_fixed_digits(&bytes[11..13])?;
    let minute = parse_fixed_digits(&bytes[14..16])?;
    let second = parse_fixed_digits(&bytes[17..19])?;
    if !(1..=12).contains(&month)
        || day < 1
        || day > i64::from(days_in_month(year as i32, month as i32))
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }

    let mut position = 19usize;
    let mut fraction_nanos: i128 = 0;
    if position < bytes.len() && bytes[position] == b'.' {
        position += 1;
        let start = position;
        while position < bytes.len() && bytes[position].is_ascii_digit() {
            position += 1;
        }
        let digits = &bytes[start..position];
        if digits.is_empty() || digits.len() > 9 {
            return None;
        }
        let mut value = parse_fixed_digits(digits)? as i128;
        for _ in digits.len()..9 {
            value *= 10;
        }
        fraction_nanos = value;
    }

    let mut offset_seconds: i64 = 0;
    if position < bytes.len() {
        match bytes[position] {
            b'Z' | b'z' => {
                position += 1;
                if position != bytes.len() {
                    return None;
                }
            }
            sign @ (b'+' | b'-') => {
                if position + 6 != bytes.len() || bytes[position + 3] != b':' {
                    return None;
                }
                let offset_hours = parse_fixed_digits(&bytes[position + 1..position + 3])?;
                let offset_minutes = parse_fixed_digits(&bytes[position + 4..position + 6])?;
                if offset_hours > 23 || offset_minutes > 59 {
                    return None;
                }
                let magnitude = offset_hours * 3600 + offset_minutes * 60;
                offset_seconds = if sign == b'+' { magnitude } else { -magnitude };
                position = bytes.len();
            }
            _ => return None,
        }
    }
    let _ = position;

    let days = days_from_civil(year, month, day);
    let seconds = days
        .checked_mul(86_400)?
        .checked_add(hour * 3600 + minute * 60 + second)?
        .checked_sub(offset_seconds)?;
    Some(i128::from(seconds) * 1_000_000_000 + fraction_nanos)
}

pub fn pnputil_executable_path() -> PathBuf {
    let system_root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    system_root.join("System32").join("pnputil.exe")
}

/// `pnputil /export-driver * <staging>`
pub fn pnputil_export_arguments(staging_directory: &Path) -> Vec<OsString> {
    vec![
        OsString::from("/export-driver"),
        OsString::from("*"),
        staging_directory.as_os_str().to_os_string(),
    ]
}

/// `pnputil /add-driver <inf> /install` or
/// `pnputil /add-driver <dir>\*.inf /subdirs /install`.
pub fn pnputil_import_arguments(source: &Path, single_inf: bool) -> Vec<OsString> {
    let full = full_path_lexical(source).unwrap_or_else(|_| source.to_path_buf());
    if single_inf {
        vec![
            OsString::from("/add-driver"),
            full.into_os_string(),
            OsString::from("/install"),
        ]
    } else {
        let pattern = full.join("*.inf");
        vec![
            OsString::from("/add-driver"),
            pattern.into_os_string(),
            OsString::from("/subdirs"),
            OsString::from("/install"),
        ]
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PnputilOutput {
    pub exit_code: i32,
    pub output: String,
    pub timed_out: bool,
}

/// Runs pnputil with both streams read before waiting and a ten minute kill timeout. The
/// caller must already be elevated; ACL staging and UAC spawning belong to the platform.
pub fn run_pnputil(
    arguments: &[OsString],
    timeout: Duration,
) -> Result<PnputilOutput, DriverError> {
    let mut command = Command::new(pnputil_executable_path());
    command
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn()?;
    let stdout_handle = child.stdout.take().map(|mut stream| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stream.read_to_end(&mut bytes);
            bytes
        })
    });
    let stderr_handle = child.stderr.take().map(|mut stream| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stream.read_to_end(&mut bytes);
            bytes
        })
    });

    let started = Instant::now();
    let mut timed_out = false;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if started.elapsed() >= timeout {
            timed_out = true;
            let _ = child.kill();
            break child.wait().ok();
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    let stdout = stdout_handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    let stderr = stderr_handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    if timed_out {
        return Ok(PnputilOutput {
            exit_code: -1,
            output: "pnputil timed out".into(),
            timed_out: true,
        });
    }
    let mut text = String::from_utf8_lossy(&stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&stderr));
    Ok(PnputilOutput {
        exit_code: status.and_then(|status| status.code()).unwrap_or(-1),
        output: text,
        timed_out: false,
    })
}

/// Last three non-empty lines of pnputil output, appended to the error message.
pub fn pnputil_failure_detail(exit_code: i32, output: &str) -> String {
    let lines: Vec<&str> = output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let tail = lines
        .iter()
        .rev()
        .take(3)
        .rev()
        .copied()
        .collect::<Vec<_>>()
        .join(" ");
    if tail.trim().is_empty() {
        format!(" (pnputil: {exit_code})")
    } else {
        format!(" (pnputil: {exit_code}) {tail}")
    }
}

/// WinTrust revocation status values that justify an offline retry without revocation
/// checking. `CERT_E_REVOKED` (0x800B010C) is intentionally not in this set.
pub fn is_offline_revocation_status(status: u32) -> bool {
    matches!(status, 0x800B_010E | 0x8009_2013)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> TempDir {
        let mut path = std::env::temp_dir();
        let unique = format!(
            "honor-net-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        path.push(unique);
        fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let file = File::create(path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
    }

    fn patch_central_attributes(path: &Path, entry_index: usize, attributes: u32) {
        let mut bytes = fs::read(path).unwrap();
        let eocd = (0..=bytes.len() - 22)
            .rev()
            .find(|&index| &bytes[index..index + 4] == b"PK\x05\x06")
            .unwrap();
        let entries = u16::from_le_bytes([bytes[eocd + 10], bytes[eocd + 11]]) as usize;
        let mut offset = u32::from_le_bytes([
            bytes[eocd + 16],
            bytes[eocd + 17],
            bytes[eocd + 18],
            bytes[eocd + 19],
        ]) as usize;
        for index in 0..entries {
            assert_eq!(&bytes[offset..offset + 4], b"PK\x01\x02");
            if index == entry_index {
                bytes[offset + 38..offset + 42].copy_from_slice(&attributes.to_le_bytes());
                break;
            }
            let name = u16::from_le_bytes([bytes[offset + 28], bytes[offset + 29]]) as usize;
            let extra = u16::from_le_bytes([bytes[offset + 30], bytes[offset + 31]]) as usize;
            let comment = u16::from_le_bytes([bytes[offset + 32], bytes[offset + 33]]) as usize;
            offset += 46 + name + extra + comment;
        }
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn host_allowlist_golden_cases() {
        assert!(is_official_driver_host("honor.com"));
        assert!(is_official_driver_host("update.platform.hihonorcloud.com"));
        assert!(is_official_driver_host("update.hihonorcdn.com"));
        assert!(is_official_driver_host("selfservice-eu.honor.com"));
        assert!(is_official_driver_host("download.hihonor.com"));
        assert!(!is_official_driver_host("notahonor.com"));
        assert!(!is_official_driver_host("hihonor.com.evil.example"));
        assert!(!is_official_driver_host("honor.com.cn"));
    }

    #[test]
    fn version_compare_and_comparability_golden_cases() {
        assert!(compare_versions("2.1.0.5", "2.1.0.10") < 0);
        assert!(compare_versions("1.12", "1.9") > 0);
        assert_eq!(compare_versions("2.0", "2.0.0"), 0);
        assert_eq!(compare_versions("1.0.0", "1.0"), 0);
        assert_eq!(compare_versions("abc", "ABC"), 0);
        assert!(compare_versions("abc", "abd") < 0);

        assert!(is_newer_version("2.1.0.10", "2.1.0.5"));
        assert!(!is_newer_version("2.1.0.5", "2.1.0.10"));
        assert!(!is_newer_version("2.1.0.5", "2.1.0.5"));
        // Date codes only compare with date codes.
        assert!(is_newer_version("20260619", "20250101"));
        assert!(!is_newer_version("20260619", "10.18.26100.3"));
        assert!(!is_comparable_version("2.5", "10.1.19627.8492"));
        assert!(is_comparable_version("1.2.3.4", "2.3.4.5.6"));
        assert!(!is_comparable_version("1.0", "0"));
        assert!(!is_comparable_version("", "1.0"));
        assert_eq!(compare_versions("2.1", "02.01"), 0);
    }

    #[test]
    fn component_diff_golden_cases() {
        let a = DriverComponent::new(1, "pkg1", "Pkg 1", "1.0", "INF");
        let b = DriverComponent::new(2, "pkg2", "Pkg 2", "1.0", "INF");
        let c = DriverComponent::new(3, "pkg3", "Pkg 3", "1.0", "INF");
        let mut b_changed = b.clone();
        b_changed.current_version = "1.1".into();
        assert!(!have_component_ids_changed(&[a.clone(), b.clone()], &[a.clone(), b_changed]));
        assert!(have_component_ids_changed(&[a.clone(), b.clone()], &[a.clone(), c.clone()]));
        assert!(have_component_ids_changed(&[a.clone(), b.clone()], &[a, b, c]));
    }

    #[test]
    fn conflicting_tied_offerings_golden_cases() {
        let map = |pairs: &[(i32, &str)]| -> BTreeMap<i32, String> {
            pairs.iter().map(|(id, version)| (*id, (*version).to_string())).collect()
        };
        assert!(!has_conflicting_tied_offerings(&[
            map(&[(23, "1.12"), (10, "2.0.1")]),
            map(&[(23, "1.12"), (10, "2.0.1")]),
        ]));
        assert!(has_conflicting_tied_offerings(&[
            map(&[(23, "1.12")]),
            map(&[(23, "1.10")]),
        ]));
        assert!(has_conflicting_tied_offerings(&[
            map(&[(23, "1.12"), (10, "2.0"), (11, "3.0")]),
            map(&[(23, "1.12"), (10, "2.1"), (11, "3.1")]),
        ]));
        assert!(!has_conflicting_tied_offerings(&[map(&[(23, "1.0")])]));
    }

    #[test]
    fn platform_response_validation_golden_cases() {
        let ok: Value = serde_json::from_str(r#"{"status":"0","components":[]}"#).unwrap();
        assert!(try_parse_platform_response(&ok).is_ok());
        for bad in [
            "[]",
            r#"{"components":[]}"#,
            r#"{"status":"1","components":[]}"#,
            r#"{"status":0,"components":[]}"#,
            r#"{"status":null,"components":[]}"#,
            r#"{"status":"0"}"#,
            r#"{"status":"0","components":null}"#,
            r#"{"status":"0","components":{}}"#,
        ] {
            let value: Value = serde_json::from_str(bad).unwrap();
            let reason = try_parse_platform_response(&value).unwrap_err();
            assert!(!reason.is_empty(), "bad json {bad}");
        }
    }

    #[test]
    fn platform_request_and_update_parsing() {
        let components = vec![
            DriverComponent::new(23, "BIOS", "BIOS", "1.12", "BIOS"),
            {
                let mut component = DriverComponent::new(76, "LuxvisionsCameraDrv", "Camera", "2.0", "DRV");
                component.app_name = Some("HonorCamera".into());
                component
            },
            DriverComponent::new(0, "Missing", "Missing", "0", ""),
        ];
        let machine = MachineIdentity {
            device_name: "MAGICBOOK".into(),
            c_version: "C233".into(),
            processor_name: "Intel Core Ultra X7 358H".into(),
            memory_gb: 32,
            identifiers: vec!["ZQC-P".into()],
        };
        let request = build_platform_request(&components, &machine, "3.3.0", "zh-CN", "Windows 11");
        assert_eq!(request["components"].as_array().unwrap().len(), 2);
        assert_eq!(request["components"][0]["PackageVersionCode"], "1.12");
        assert_eq!(request["components"][0]["componentID"], "23");
        assert_eq!(request["components"][1]["AppName"], "HonorCamera");
        assert_eq!(request["rules"]["Dashboard"], "BIOS:1.12;LuxvisionsCameraDrv:2.0;");
        assert_eq!(request["rules"]["C_version"], "C233");
        assert_eq!(request["rules"]["DeviceName"], "MAGICBOOK");
        assert_eq!(request["rules"]["Language"], "zh-CN");
        assert_eq!(request["rules"]["FirmWare"], "");

        let response: Value = serde_json::from_str(
            r#"{
                "status": "0",
                "components": [
                    {
                        "componentID": "23",
                        "version": "1.14",
                        "versionID": "v-23",
                        "url": "https://update.hihonorcdn.com/TDS/data/files/p3/f1/",
                        "size": "12345",
                        "sha256": "ABCDEF",
                        "releaseDate": "2026-06-19T10:00:00"
                    },
                    {
                        "componentID": 76,
                        "name": "2.4",
                        "url": "https://update.hihonorcloud.com/TDS/data/files/p3/f2/",
                        "hash": "FFFF"
                    },
                    {"componentID": "999", "version": "9", "url": "https://srv/x"}
                ]
            }"#,
        )
        .unwrap();
        let (updates, versions) = parse_platform_response(&response, &components).unwrap();
        assert_eq!(versions.get(&23).map(String::as_str), Some("1.14"));
        assert_eq!(versions.get(&76).map(String::as_str), Some("2.4"));
        assert!(!versions.contains_key(&999));
        let bios = updates.iter().find(|update| update.component.id == 23).unwrap();
        assert_eq!(bios.version, "1.14");
        assert_eq!(bios.version_id, "v-23");
        assert_eq!(bios.size, 12345);
        assert_eq!(bios.sha256.as_deref(), Some("ABCDEF"));
        assert_eq!(bios.release_date.as_deref(), Some("2026-06-19"));
        assert!(bios.is_update);
        let camera = updates.iter().find(|update| update.component.id == 76).unwrap();
        assert_eq!(camera.sha256.as_deref(), Some("FFFF"));
        assert!(camera.is_update);
    }

    #[test]
    fn support_endpoint_region_ordering() {
        let ru = preferred_support_endpoints(UiLanguage::Russian);
        assert_eq!(ru.map(|endpoint| endpoint.country_code), ["UZ", "GB", "CN"]);
        let zh = preferred_support_endpoints(UiLanguage::from_locale("zh_cn"));
        assert_eq!(zh.map(|endpoint| endpoint.country_code), ["CN", "GB", "UZ"]);
        let en = preferred_support_endpoints(UiLanguage::from_locale("en-US"));
        assert_eq!(en.map(|endpoint| endpoint.country_code), ["GB", "CN", "UZ"]);
        assert_eq!(UiLanguage::from_locale("ru-RU"), UiLanguage::Russian);
        assert_eq!(CHINESE_PACKAGE_ENDPOINT.minimal_parameters, true);
        assert_eq!(CHINESE_PACKAGE_ENDPOINT.site_code, "");
        assert_eq!(GB_SUPPORT_ENDPOINT.language, "en");
        assert_eq!(UZ_SUPPORT_ENDPOINT.language, "ru");
    }

    #[test]
    fn support_jsonp_url_and_parsing() {
        let url = build_support_jsonp_url(
            GB_SUPPORT_ENDPOINT,
            "/knowledgeBase/getKnowCatalog/1000",
            &[("knowTypeId", "63"), ("offeringCode", "OFFE00461151")],
        );
        assert!(url.starts_with("https://selfservice-eu.honor.com/ccpcmd/services/dispatch/secured/CCPC/EN/knowledgeBase/getKnowCatalog/1000?"));
        assert!(url.contains("areaCode=GB"));
        assert!(url.contains("langCode=en"));
        assert!(url.contains("channelCode=HONOR"));
        assert!(url.contains("countryCode=GB"));
        assert!(url.contains("country=GB"));
        assert!(url.contains("language=en"));
        assert!(url.contains("siteCode=en_GB_X"));
        assert!(url.contains("jsonp=callback"));
        assert!(url.ends_with("&jsonp=callback"));

        let minimal = build_support_jsonp_url(
            CHINESE_PACKAGE_ENDPOINT,
            "/knowledgeBase/getServicePolicy/1000",
            &[("knowTypeId", "6310")],
        );
        assert!(minimal.contains("areaCode=CN"));
        assert!(minimal.contains("langCode=zh-cn"));
        assert!(!minimal.contains("siteCode="));
        assert!(!minimal.contains("channelCode="));

        let value = parse_jsonp("callback({\"responseCode\":\"200\",\"responseData\":{}});").unwrap();
        assert_eq!(value["responseCode"], "200");
        assert!(parse_jsonp("not jsonp").is_err());
        assert!(parse_jsonp("()").is_err());
        assert!(parse_jsonp("cb(bad json)").is_err());

        let products: Value = serde_json::from_str(
            r#"{"responseCode":"200","responseData":{"productList":[
                {"offeringCode":"OFFE1","displayName":"MagicBook Pro 14","productName":"ZQC-P","keyword":"2026"},
                {"productId":"OFFE2","displayName":"MagicBook 16"}
            ]}}"#,
        )
        .unwrap();
        let parsed = parse_support_products(&products);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].offering_code, "OFFE1");
        assert!(parsed[0].description.contains("MagicBook Pro 14"));
        assert!(parsed[0].description.contains("ZQC-P"));
        assert_eq!(parsed[1].offering_code, "OFFE2");

        let catalog: Value = serde_json::from_str(
            r#"{"responseData":{"catalogList":[
                {"knowTypeId":"6310","knowTypeName":"BIOS"},
                {"knowTypeId":"","knowTypeName":"ignored"}
            ]}}"#,
        )
        .unwrap();
        let categories = parse_catalog_categories(&catalog).unwrap();
        assert_eq!(categories, vec![SupportCategory { id: "6310".into(), name: "BIOS".into() }]);

        let policies: Value = serde_json::from_str(
            r#"{"responseData":{"detailList":[
                {"resourceTitle":"BIOS Firmware 1.14","versionNumber":"1.14","downloadUrl":"https://selfservice-cn.honor.com/a.zip","updateTime":"2026-06-19"},
                {"resourceTitle":"No URL","versionNumber":"1.0"}
            ]}}"#,
        )
        .unwrap();
        let packages = parse_service_packages(&policies, "6310", "BIOS").unwrap();
        assert_eq!(packages.len(), 1);
        assert_eq!(packages[0].title, "BIOS Firmware 1.14");
        assert_eq!(packages[0].version, "1.14");
        assert_eq!(packages[0].update_time.as_deref(), Some("2026-06-19"));
    }

    #[test]
    fn support_normalization_and_classification() {
        assert_eq!(normalize_support_version("Chipset 10.1.56.27 for Win11 23.2"), "10.1.56.27");
        assert_eq!(normalize_support_version("BIOS 20260619"), "20260619");
        assert_eq!(normalize_support_version("Audio 2.0"), "2.0");
        assert_eq!(normalize_support_version("  123  "), "123");
        assert_eq!(normalize_support_version("1.2"), "1.2");

        assert_eq!(normalize_release_date(Some("2026-06-19T10:00:00")), Some("2026-06-19".into()));
        assert_eq!(normalize_release_date(Some("2026/6/9")), Some("2026-06-09".into()));
        assert_eq!(normalize_release_date(Some("20260619")), Some("2026-06-19".into()));
        assert_eq!(normalize_release_date(Some("06/19/2026")), Some("2026-06-19".into()));
        assert_eq!(normalize_release_date(Some("garbage")), None);
        assert_eq!(normalize_release_date(None), None);

        assert_eq!(normalize_support_title("Audio Firmware", ""), "Audio");
        assert_eq!(normalize_support_title("Chipset 10.1.56.27", "10.1.56.27"), "Chipset");
        assert_eq!(normalize_support_title("Camera_Driver_ 1.2", "1.2"), "Camera_Driver");
        assert_eq!(normalize_support_title("Audio 1.2 Firmware", "1.2"), "Audio");

        assert_eq!(support_component_id("BIOS Firmware", "6310"), 23);
        assert_eq!(support_component_id("Intel Camera", "6310"), 76);
        assert_eq!(support_component_id("Graphics", "633"), 3);
        assert_eq!(support_component_id("Audio", "639"), 14);
        assert_eq!(support_component_id("Unknown", "999"), 0);
        let stable = stable_support_component_id("6310|Unknown");
        assert!((1000..1_001_000).contains(&stable));
        assert_eq!(stable, stable_support_component_id("6310|Unknown"));
        assert_ne!(stable, stable_support_component_id("6310|Other"));
    }

    #[test]
    fn product_scoring_and_offering_selection() {
        let machine = MachineIdentity {
            device_name: "ZQC-P".into(),
            c_version: "C233".into(),
            processor_name: "Intel(R) Core(TM) Ultra X7 358H".into(),
            memory_gb: 32,
            identifiers: vec!["ZQC-P".into(), "C233".into()],
        };
        assert_eq!(known_support_offerings(&machine), vec!["OFFE00461151"]);
        let tokens = processor_identity_tokens(&machine.processor_name);
        assert!(tokens.iter().any(|token| token == "358H"));

        let good = SupportProduct {
            offering_code: "A".into(),
            description: "MagicBook Pro 14 2026 ZQC-P Ultra 358H 32GB".into(),
        };
        let other = SupportProduct {
            offering_code: "B".into(),
            description: "MagicBook 16 2026 JGC-N Ultra 358H".into(),
        };
        assert!(score_product(&good, &machine) >= 130);
        assert_eq!(score_product(&other, &machine), 0);
        assert_eq!(select_support_offerings(&[good, other], &machine), vec!["A"]);

        // Low-score ties with a processor present are ambiguous and skipped.
        let tie_machine = MachineIdentity {
            device_name: "X".into(),
            c_version: "".into(),
            processor_name: "358H".into(),
            memory_gb: 0,
            identifiers: vec!["ABC1".into()],
        };
        let p1 = SupportProduct { offering_code: "P1".into(), description: "Product ABC1".into() };
        let p2 = SupportProduct { offering_code: "P2".into(), description: "Other ABC1".into() };
        let s1 = score_product(&p1, &tie_machine);
        let s2 = score_product(&p2, &tie_machine);
        assert_eq!(s1, s2);
        assert!(s1 >= 100 && s1 < 130);
        assert!(select_support_offerings(&[p1, p2], &tie_machine).is_empty());
    }

    #[test]
    fn component_answered_and_paint_rules() {
        let req = vec![
            DriverComponent::new(23, "bios", "BIOS", "1.0", "BIOS"),
            DriverComponent::new(10, "gpu", "GPU", "2.0", "DRV"),
        ];
        let partial = collect_answered_component_ids(&[&[10]]);
        assert!(!are_all_components_answered(&req, &partial));
        let all = collect_answered_component_ids(&[&[10], &[23]]);
        assert!(are_all_components_answered(&req, &all));

        let catalog_mix = vec![
            DriverComponent::new(23, "bios", "BIOS", "1.0", "BIOS"),
            DriverComponent::new(10, "gpu", "GPU", "2.0", "DRV"),
            DriverComponent::new(30, "npu", "NPU", "0", "DRV"),
            DriverComponent::new(31, "nfc", "NFC", "", "DRV"),
            DriverComponent::new(87, "vdisplay", "Virtual Display", "1.0", "DRV"),
        ];
        assert!(are_all_components_answered(
            &catalog_mix,
            &collect_answered_component_ids(&[&[10, 23]])
        ));
        assert!(!are_all_components_answered(
            &catalog_mix,
            &collect_answered_component_ids(&[&[10]])
        ));

        assert!(!should_paint_row_as_updated(true, false, false, false));
        assert!(should_paint_row_as_updated(true, false, true, false));
        assert!(should_paint_row_as_updated(true, false, false, true));
        assert!(!should_paint_row_as_updated(false, false, true, true));
        assert!(!should_paint_row_as_updated(true, true, true, true));
    }

    #[test]
    fn download_url_rules() {
        let directory = get_download_url(
            "http://update.hihonorcdn.com/TDS/data/files/p3/s15/G1/f1/",
        )
        .unwrap();
        assert_eq!(
            directory.as_str(),
            "https://update.hihonorcdn.com/TDS/data/files/p3/s15/G1/f1/full/update.zip"
        );
        assert!(is_valid_driver_download_url(&directory));

        let cloud = get_download_url("http://update.platform.hihonorcloud.com/f1").unwrap();
        assert_eq!(cloud.as_str(), "https://update.platform.hihonorcloud.com/f1/full/update.zip");

        // Explicit non-default port is cleared, matching UriBuilder { Port = -1 }.
        let port = get_download_url("https://update.hihonorcdn.com:8443/f1/").unwrap();
        assert_eq!(port.port(), None);
        assert!(port.as_str().starts_with("https://update.hihonorcdn.com/"));

        // honor.com directory URLs do not get the CDN suffix.
        let honor = get_download_url("https://selfservice-cn.honor.com/some/dir/").unwrap();
        assert_eq!(honor.path(), "/some/dir/");

        let archive = get_download_url("https://selfservice-cn.honor.com/pkg.zip").unwrap();
        assert_eq!(archive.as_str(), "https://selfservice-cn.honor.com/pkg.zip");

        assert!(get_download_url("not a url").is_err());
        assert!(validate_driver_download_url(&Url::parse("http://honor.com/a.zip").unwrap()).is_err());
        assert!(validate_driver_download_url(&Url::parse("https://notahonor.com/a.zip").unwrap()).is_err());
        assert!(validate_driver_download_url(&Url::parse("https://honor.com:8443/a.zip").unwrap()).is_err());
        assert!(validate_driver_download_url(&Url::parse("https://honor.com/a.zip").unwrap()).is_ok());
        assert!(is_missing_package_status(404));
        assert!(is_missing_package_status(410));
        assert!(!is_missing_package_status(403));
        assert!(!is_missing_package_status(200));
    }

    #[test]
    fn safe_file_names_and_staging_paths() {
        assert_eq!(safe_file_name(r#"a<b>c:d"e/f\g|h?i*j"#), "a_b_c_d_e_f_g_h_i_j");
        assert_eq!(safe_file_name("  ..\\evil/..  "), ".._evil_..");
        assert_eq!(safe_file_name("   "), "HONOR-driver");
        assert_eq!(safe_file_name("3.3.0"), "3.3.0");
        let root = Path::new(r"C:\Users\u\AppData\Local\HonorMagicBookHelper\DriverUpdates");
        assert_eq!(
            driver_staging_directory(root, 23, "1.2/../../evil"),
            root.join("23_1.2_.._.._evil")
        );
        assert_eq!(
            driver_staging_directory(root, 65, "10.1.56.27"),
            root.join("65_10.1.56.27")
        );
    }

    #[test]
    fn archive_attribute_checks_golden_cases() {
        assert!(is_unsafe_entry_attributes(0xA1FF_0000));
        assert!(is_unsafe_entry_attributes(0x0000_0400));
        assert!(!is_unsafe_entry_attributes(0x81A4_0000));
        assert!(!is_unsafe_entry_attributes(0x0000_0020));
    }

    #[test]
    fn archive_rejects_existing_file_and_preserves_it() {
        let temp = temp_dir("existing");
        let archive = temp.path().join("sample.zip");
        write_zip(&archive, &[("driver.inf", b"data")]);
        let destination = temp.path().join("out");
        fs::create_dir_all(&destination).unwrap();
        fs::write(destination.join("driver.inf"), b"existing").unwrap();

        let result = extract_archive(&archive, &destination);
        assert!(matches!(result, Err(DriverError::Io(_))));
        assert_eq!(fs::read(destination.join("driver.inf")).unwrap(), b"existing");
    }

    #[test]
    fn archive_rejects_symlink_entries_before_creating() {
        let temp = temp_dir("symlink");
        let archive = temp.path().join("sym.zip");
        write_zip(&archive, &[("link", b"target")]);
        patch_central_attributes(&archive, 0, 0xA1FF_0000);
        let destination = temp.path().join("out");
        fs::create_dir_all(&destination).unwrap();
        let result = extract_archive(&archive, &destination);
        assert!(matches!(result, Err(DriverError::InvalidData(_))));
        assert!(!destination.join("link").exists());

        // Windows reparse point attribute alone is also rejected.
        let reparse = temp.path().join("reparse.zip");
        write_zip(&reparse, &[("link", b"target")]);
        patch_central_attributes(&reparse, 0, 0x0000_0400);
        let dest2 = temp.path().join("out2");
        fs::create_dir_all(&dest2).unwrap();
        assert!(matches!(
            extract_archive(&reparse, &dest2),
            Err(DriverError::InvalidData(_))
        ));
        assert!(!dest2.join("link").exists());
    }

    #[test]
    fn archive_rejects_traversal_and_absolute_paths() {
        let temp = temp_dir("traversal");
        for (name, file) in [
            ("../evil.txt", "dotdot.zip"),
            ("/abs.txt", "abs.zip"),
            ("C:/drive.txt", "drive.zip"),
            ("a/../../escape.txt", "escape.zip"),
        ] {
            let archive = temp.path().join(file);
            write_zip(&archive, &[(name, b"evil")]);
            let destination = temp.path().join(format!("out-{file}"));
            fs::create_dir_all(&destination).unwrap();
            let result = extract_archive(&archive, &destination);
            assert!(
                matches!(&result, Err(DriverError::InvalidData(_))),
                "entry {name} should be rejected, got {result:?}"
            );
            assert!(!temp.path().join("evil.txt").exists());
            assert!(!temp.path().join("escape.txt").exists());
        }

        // Internal normalization that stays inside the root is allowed, like GetFullPath.
        let archive = temp.path().join("inside.zip");
        write_zip(&archive, &[("dir/../inside.txt", b"ok")]);
        let destination = temp.path().join("inside-out");
        fs::create_dir_all(&destination).unwrap();
        extract_archive(&archive, &destination).unwrap();
        assert_eq!(fs::read(destination.join("inside.txt")).unwrap(), b"ok");
    }

    #[test]
    fn archive_budgets_entries_and_bytes() {
        let temp = temp_dir("budget");
        let archive = temp.path().join("two.zip");
        write_zip(&archive, &[("a.txt", b"aaaa"), ("b.txt", b"bbbb")]);
        let destination = temp.path().join("out");
        let mut budget = ExtractionBudget::with_limits(MAX_TOTAL_EXTRACT_BYTES, 1, 128);
        assert!(matches!(
            extract_archive_with_budget(&archive, &destination, &mut budget),
            Err(DriverError::InvalidData(_))
        ));

        let dest_bytes = temp.path().join("out-bytes");
        let mut budget = ExtractionBudget::with_limits(6, 20_000, 128);
        assert!(matches!(
            extract_archive_with_budget(&archive, &dest_bytes, &mut budget),
            Err(DriverError::InvalidData(_))
        ));
        assert!(budget.total_bytes() > 6);
    }

    #[test]
    fn nested_archive_budget_is_shared_golden_case() {
        let temp = temp_dir("nested");
        let nested_root = temp.path().join("nested");
        fs::create_dir_all(&nested_root).unwrap();
        for index in 0..2 {
            let inner = nested_root.join(format!("part{index}.zip"));
            write_zip(&inner, &[("blob.bin", &[0u8; 60])]);
        }
        let mut budget = ExtractionBudget::with_limits(100, 20_000, 128);
        let result = extract_nested_archives_safely(&nested_root, &mut budget);
        assert!(matches!(result, Err(DriverError::InvalidData(_))));
        assert!(budget.total_bytes() > 100);
        assert_eq!(budget.archives(), 2);
    }

    #[test]
    fn ensure_no_reparse_points_accepts_dotdot_filename() {
        let temp = temp_dir("dots");
        let root = temp.path();
        let target = root.join("..notes.txt");
        ensure_no_reparse_points(root, &target).unwrap();
        let outside = temp.path().parent().unwrap().join("outside.txt");
        assert!(ensure_no_reparse_points(root, &outside).is_err());
    }

    #[test]
    fn transfer_result_validation_golden_cases() {
        let start = "2026-12-27T10:00:00Z";
        let start_nanos = parse_utc_timestamp_nanos(start).unwrap();
        let later = "2026-12-27T10:00:01.1234567Z";
        let later_nanos = parse_utc_timestamp_nanos(later).unwrap();
        assert!(later_nanos > start_nanos);
        assert_eq!(
            parse_utc_timestamp_nanos("2026-12-27T12:00:00+02:00"),
            Some(start_nanos)
        );

        let forged_success = DriverTransferResult {
            succeeded: true,
            package_count: 10,
            reboot_required: false,
            error: None,
            written_at_utc: Some(later.into()),
        };
        assert!(!should_accept_result(Some(&forged_success), 1, start_nanos));
        assert!(should_accept_result(Some(&forged_success), 0, start_nanos));
        let stale = DriverTransferResult {
            written_at_utc: Some("2026-12-27T09:59:59Z".into()),
            ..forged_success.clone()
        };
        assert!(!should_accept_result(Some(&stale), 0, start_nanos));
        let failure = DriverTransferResult {
            succeeded: false,
            package_count: 0,
            reboot_required: false,
            error: Some("err".into()),
            written_at_utc: Some(later.into()),
        };
        assert!(should_accept_result(Some(&failure), 1, start_nanos));
        assert!(!should_accept_result(None, 0, start_nanos));

        let parsed = parse_transfer_result_json(
            br#"{"Succeeded":true,"PackageCount":3,"RebootRequired":true,"Error":null,"WrittenAtUtc":"2026-12-27T10:00:01Z"}"#,
        )
        .unwrap();
        assert!(parsed.succeeded);
        assert_eq!(parsed.package_count, 3);
        assert!(parsed.reboot_required);
        assert!(parsed.written_at_nanos().is_some());
        assert!(parse_transfer_result_json(br#"{"bad":1"#).is_err());
    }

    #[test]
    fn transfer_lock_and_run_id_golden_cases() {
        let base = parse_utc_timestamp_nanos("2026-12-27T10:00:00Z").unwrap();
        let plus_second = parse_utc_timestamp_nanos("2026-12-27T10:00:01Z").unwrap();
        let plus_ten_minutes = parse_utc_timestamp_nanos("2026-12-27T10:10:00Z").unwrap();
        assert!(is_transfer_lock_active(42, base, Some(plus_second)));
        assert!(!is_transfer_lock_active(42, base, None));
        assert!(!is_transfer_lock_active(42, base, Some(plus_ten_minutes)));
        assert!(!is_transfer_lock_active(0, base, Some(base)));

        assert!(is_trusted_owner_sid_string("S-1-5-18"));
        assert!(is_trusted_owner_sid_string("S-1-5-32-544"));
        assert!(!is_trusted_owner_sid_string("S-1-5-32-545"));
        assert!(!is_trusted_owner_sid_string("S-1-5-21-1"));

        assert!(is_valid_run_id("0123456789abcdef0123456789ABCDEF"));
        assert!(!is_valid_run_id("0123"));
        assert!(!is_valid_run_id("0123456789abcdef0123456789abcdeg"));
        let dir = Path::new(r"C:\ProgramData\HonorMagicBookHelper");
        assert_eq!(
            transfer_result_file(dir, Some("0123456789abcdef0123456789abcdef")),
            dir.join("driver-transfer-0123456789abcdef0123456789abcdef.json")
        );
        assert_eq!(transfer_result_file(dir, None), dir.join("driver-transfer.json"));
    }

    #[test]
    fn pnputil_arguments_and_details() {
        let staging = Path::new(r"C:\Temp\staging");
        assert_eq!(
            pnputil_export_arguments(staging),
            vec![
                OsString::from("/export-driver"),
                OsString::from("*"),
                staging.as_os_str().to_os_string()
            ]
        );
        let inf = Path::new(r"C:\drivers\foo.inf");
        let single = pnputil_import_arguments(inf, true);
        assert_eq!(single[0], OsString::from("/add-driver"));
        assert_eq!(single[1], inf.as_os_str().to_os_string());
        assert_eq!(single[2], OsString::from("/install"));
        let folder = pnputil_import_arguments(Path::new(r"C:\drivers"), false);
        assert_eq!(folder[0], OsString::from("/add-driver"));
        assert!(folder[1].to_string_lossy().ends_with("drivers\\*.inf"));
        assert_eq!(folder[2], OsString::from("/subdirs"));
        assert_eq!(folder[3], OsString::from("/install"));

        assert_eq!(pnputil_failure_detail(5, ""), " (pnputil: 5)");
        assert_eq!(
            pnputil_failure_detail(5, "a\nb\n \nc\nd\n"),
            " (pnputil: 5) b c d"
        );
    }

    #[test]
    fn offline_revocation_classification() {
        assert!(is_offline_revocation_status(0x800B010E));
        assert!(is_offline_revocation_status(0x80092013));
        assert!(!is_offline_revocation_status(0x800B010C));
        assert!(!is_offline_revocation_status(0x800B0100));
    }
}
