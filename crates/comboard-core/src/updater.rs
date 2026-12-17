//! GitHub Releases updater: version checks, validated downloads and the Windows
//! self-replace script.
//!
//! Security rules, carried over from the Python app:
//! * only HTTPS, no credentials in URLs, only GitHub hosts (and its download CDN);
//! * every redirect hop is validated before it is followed;
//! * API responses and downloads are size-capped, and GitHub's SHA-256 digest is checked;
//! * paths written into the batch script are checked for characters cmd.exe would interpret.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::pyjson::{self, get, get_bool, get_str_or, py_int, truthy};
use crate::pytext;
use crate::workflow::store::{app_data_file, read_json, write_atomic};

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_REPO_OWNER: &str = "max071985";
pub const DEFAULT_REPO_NAME: &str = "com-helper";
pub const DEFAULT_REPO_SLUG: &str = "max071985/com-helper";
pub const DEFAULT_REPO_URL: &str = "https://github.com/max071985/com-helper";
pub const RELEASES_PAGE_URL: &str = "https://github.com/max071985/com-helper/releases";
pub const GITHUB_API_BASE: &str = "https://api.github.com";
/// Total budget of one GitHub API request.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// Total sanity cap of one download hop. Slow links are bounded by `IDLE_TIMEOUT` instead: the body may
/// take as long as it needs while data keeps arriving (the size cap and the cancel flag bound the work).
pub const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60 * 60);
/// Budget for DNS, TCP and TLS setup of every request.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Longest wait for the response headers, and for each read of the body (restarts on every read).
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
/// The only executable Install & Restart puts in place of the running app.
pub const APP_EXE_NAME: &str = "COMBoardDiff.exe";
pub const SETTINGS_SCHEMA_VERSION: i64 = 1;
pub const MAX_API_RESPONSE_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_DOWNLOAD_BYTES: u64 = 250 * 1024 * 1024;
const MAX_REDIRECTS: usize = 10;

pub fn user_agent() -> String {
    format!("COMBoardDiff/{APP_VERSION}")
}

/// Which hosts a URL may point at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostSet {
    /// Release pages shown to the user.
    Web,
    /// API calls and downloads (GitHub plus its `*.githubusercontent.com` CDN).
    Download,
}

impl HostSet {
    fn hosts(self) -> &'static [&'static str] {
        match self {
            HostSet::Web => &["github.com"],
            HostSet::Download => &[
                "github.com",
                "api.github.com",
                "objects.githubusercontent.com",
                "release-assets.githubusercontent.com",
                "codeload.github.com",
            ],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateError(pub String);

impl std::fmt::Display for UpdateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for UpdateError {}

fn err<T>(msg: impl Into<String>) -> Result<T, UpdateError> {
    Err(UpdateError(msg.into()))
}

static REPO_SLUG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9](?:[A-Za-z0-9-]{0,38})/[A-Za-z0-9._-]{1,100}$").expect("slug regex"));
static SHA256_HEX_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{64}$").expect("sha regex"));
static VERSION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:[a-zA-Z_-]*?)(\d+(?:\.\d+)*)(?:-([0-9A-Za-z.-]+))?(?:\+[0-9A-Za-z.-]+)?$").expect("version regex")
});
static STAGING_UNSAFE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^A-Za-z0-9._-]").expect("staging regex"));
const UNSAFE_BATCH_CHARS: &[char] = &['"', '%', '!', '&', '|', '<', '>', '^', '\r', '\n', '\0'];

/// Validate and normalise a GitHub `owner/repo` slug.
pub fn validate_repo_slug(slug: &str) -> Result<String, UpdateError> {
    let cleaned = pytext::strip(slug).trim_matches('/');
    if cleaned.is_empty() || cleaned.split('/').any(|p| p == "..") || !REPO_SLUG_RE.is_match(cleaned) {
        return err(format!("Invalid GitHub repository slug: {}", pytext::repr(slug)));
    }
    Ok(cleaned.to_string())
}

/// True if `host` is a syntactically valid ASCII DNS hostname.
fn is_valid_dns_host(host: &str) -> bool {
    !host.is_empty()
        && host.split('.').all(|lbl| {
            !lbl.is_empty()
                && lbl.len() <= 63
                && lbl.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !lbl.starts_with('-')
                && !lbl.ends_with('-')
        })
}

/// True if `hostname` is an allowed GitHub host (or a CDN subdomain, for downloads).
pub fn is_trusted_github_host(hostname: &str, set: HostSet) -> bool {
    let lower = pytext::strip(hostname).to_lowercase();
    let host = lower.trim_end_matches('.');
    if host.is_empty() {
        return false;
    }
    if set.hosts().contains(&host) {
        return true;
    }
    set == HostSet::Download
        && is_valid_dns_host(host)
        && host.len() > ".githubusercontent.com".len()
        && host.ends_with(".githubusercontent.com")
}

/// The parts of `urllib.parse.urlsplit` the validator needs.
struct UrlParts {
    scheme: String,
    username: Option<String>,
    password: Option<String>,
    hostname: Option<String>,
    port: Option<String>,
}

fn urlsplit(url: &str) -> Result<UrlParts, UpdateError> {
    let url: String = url.chars().filter(|c| !matches!(c, '\t' | '\r' | '\n')).collect();
    let mut rest = url.as_str();
    let mut scheme = String::new();
    if let Some(i) = rest.find(':') {
        let candidate = &rest[..i];
        if i > 0
            && candidate.as_bytes()[0].is_ascii_alphabetic()
            && candidate.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))
        {
            scheme = candidate.to_ascii_lowercase();
            rest = &rest[i + 1..];
        }
    }
    let mut netloc = "";
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        netloc = &after[..end];
    }
    if netloc.contains('[') != netloc.contains(']') {
        return err("Invalid IPv6 URL");
    }
    let (userinfo, hostport) = match netloc.rfind('@') {
        Some(i) => (Some(&netloc[..i]), &netloc[i + 1..]),
        None => (None, netloc),
    };
    let (username, password) = match userinfo {
        None => (None, None),
        Some(u) => match u.split_once(':') {
            Some((name, pw)) => (Some(name.to_string()), Some(pw.to_string())),
            None => (Some(u.to_string()), None),
        },
    };
    let (host, port) = if let Some(bracketed) = hostport.strip_prefix('[') {
        match bracketed.split_once(']') {
            Some((h, rest)) => (h, rest.strip_prefix(':').map(str::to_string)),
            None => ("", None),
        }
    } else {
        match hostport.split_once(':') {
            Some((h, p)) => (h, Some(p.to_string())),
            None => (hostport, None),
        }
    };
    let hostname = (!host.is_empty()).then(|| host.to_lowercase());
    Ok(UrlParts { scheme, username, password, hostname, port })
}

/// Validate a credential-free HTTPS URL on a trusted GitHub host.
pub fn validate_https_url(url: &str, set: HostSet) -> Result<String, UpdateError> {
    let cleaned = pytext::strip(url);
    if cleaned.chars().any(|c| c == '\\' || c.is_control() || c.is_whitespace()) {
        return err(format!("Refusing URL containing invalid characters: {}", pytext::repr(url)));
    }
    let parts = urlsplit(cleaned)?;
    if parts.scheme != "https" {
        return err(format!("Refusing non-HTTPS URL: {}", pytext::repr(url)));
    }
    if parts.username.is_some() || parts.password.is_some() {
        return err("Refusing URL containing embedded credentials.");
    }
    if let Some(port) = parts.port.as_deref() {
        if port != "443" {
            return err(format!("Refusing non-standard HTTPS port in URL: {}", pytext::repr(url)));
        }
    }
    let hostname = parts.hostname.unwrap_or_default();
    if !is_trusted_github_host(&hostname, set) {
        return err(format!("Refusing untrusted host {} in URL: {}", pytext::repr(&hostname), pytext::repr(url)));
    }
    Ok(cleaned.to_string())
}

/// `str(path.resolve())` for a path that may not exist: absolute, normalised, backslashes.
pub fn resolve_path(path: &Path) -> PathBuf {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut out = PathBuf::new();
    for comp in abs.components() {
        match comp {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// A sanitised staging directory strictly inside `base_dir`.
pub fn safe_staging_subdir(version_label: &str, base_dir: Option<&Path>) -> Result<PathBuf, UpdateError> {
    let root = resolve_path(&base_dir.map_or_else(default_updates_dir, Path::to_path_buf));
    let sanitized = STAGING_UNSAFE_RE.replace_all(pytext::strip(version_label), "_").into_owned();
    let trimmed = sanitized.trim_start_matches(['.', '_']);
    let name = if trimmed.is_empty() { "release" } else { trimmed };
    let target = resolve_path(&root.join(format!("rel_{name}")));
    if !target.starts_with(&root) {
        return err(format!("Invalid staging directory for version {}", pytext::repr(version_label)));
    }
    Ok(target)
}

fn validate_batch_path(path: &Path, label: &str) -> Result<String, UpdateError> {
    let resolved = resolve_path(path).to_string_lossy().into_owned();
    if resolved.is_empty() || resolved.contains(UNSAFE_BATCH_CHARS) {
        return err(format!("Unsafe characters in {label} path: {}", pytext::repr(&resolved)));
    }
    Ok(resolved)
}

/// Parsed version: numeric core and prerelease tokens (`(0, n)` numeric, `(1, s)` text).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum PreToken {
    Num(u64),
    Text(String),
}

pub type ParsedVersion = (Vec<u64>, Vec<PreToken>);

/// Parse a SemVer-like version or tag (e.g. `v1.2.3-rc.1+build`).
pub fn parse_version(raw: &str) -> Option<ParsedVersion> {
    let text = pytext::strip(raw);
    if text.is_empty() {
        return None;
    }
    let caps = VERSION_RE.captures(text)?;
    let core = caps[1]
        .split('.')
        .map(|p| pytext::parse_int(p).map(|v| v.max(0) as u64))
        .collect::<Option<Vec<_>>>()?;
    let mut pre = Vec::new();
    if let Some(p) = caps.get(2) {
        for token in p.as_str().split('.') {
            if token.is_empty() {
                return None;
            }
            if token.bytes().all(|b| b.is_ascii_digit()) {
                pre.push(PreToken::Num(token.parse().unwrap_or(u64::MAX)));
            } else {
                pre.push(PreToken::Text(token.to_lowercase()));
            }
        }
    }
    Some((core, pre))
}

/// -1 / 0 / 1; None if either version cannot be parsed.
pub fn compare_versions(v1: &str, v2: &str) -> Option<i32> {
    let (mut core1, pre1) = parse_version(v1)?;
    let (mut core2, pre2) = parse_version(v2)?;
    let n = core1.len().max(core2.len());
    core1.resize(n, 0);
    core2.resize(n, 0);
    let sign = |o: std::cmp::Ordering| o as i32;
    if core1 != core2 {
        return Some(sign(core1.cmp(&core2)));
    }
    match (pre1.is_empty(), pre2.is_empty()) {
        (true, true) => return Some(0),
        (true, false) => return Some(1),
        (false, true) => return Some(-1),
        _ => {}
    }
    for (a, b) in pre1.iter().zip(&pre2) {
        if a != b {
            return Some(sign(a.cmp(b)));
        }
    }
    Some(sign(pre1.len().cmp(&pre2.len())))
}

/// True if `remote` is strictly newer than `current` (false when either is unparseable).
pub fn is_newer_version(remote: &str, current: &str) -> bool {
    compare_versions(remote, current).is_some_and(|c| c > 0)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    pub download_url: String,
    pub size: u64,
    pub content_type: String,
    pub digest: String,
}

/// The best Windows asset: the app's .exe, any .exe, the app's .zip, any .zip.
pub fn select_preferred_asset(assets: &[ReleaseAsset]) -> Option<&ReleaseAsset> {
    let named = |n: &str| {
        let low = n.to_lowercase();
        low.contains("comboarddiff") || low.contains("com-helper")
    };
    let ext = |n: &str, e: &str| n.to_lowercase().ends_with(e);
    assets
        .iter()
        .find(|a| ext(&a.name, ".exe") && named(&a.name))
        .or_else(|| assets.iter().find(|a| ext(&a.name, ".exe")))
        .or_else(|| assets.iter().find(|a| ext(&a.name, ".zip") && named(&a.name)))
        .or_else(|| assets.iter().find(|a| ext(&a.name, ".zip")))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReleaseInfo {
    pub tag_name: String,
    pub version: String,
    pub name: String,
    pub body: String,
    pub html_url: String,
    pub published_at: String,
    pub prerelease: bool,
    pub draft: bool,
    pub assets: Vec<ReleaseAsset>,
}

impl ReleaseInfo {
    pub fn preferred_asset(&self) -> Option<&ReleaseAsset> {
        select_preferred_asset(&self.assets)
    }
}

fn normalize_version_string(tag: &str) -> String {
    let s = pytext::strip(tag);
    let mut chars = s.chars();
    match (chars.next(), chars.next()) {
        (Some('v' | 'V'), Some(d)) if pytext::is_digit_str(&d.to_string()) => s[1..].to_string(),
        _ => s.to_string(),
    }
}

/// One item of the GitHub Releases API response, read leniently.
pub fn parse_release_item(item: &Value) -> ReleaseInfo {
    let s = |key: &str, default: &str| pytext::strip(&get_str_or(item, key, default)).to_string();
    let tag_name = s("tag_name", "");
    let version = normalize_version_string(&tag_name);
    let name_default = if tag_name.is_empty() { "Release".to_string() } else { tag_name.clone() };
    let name = s("name", &name_default);
    let html_url = validate_https_url(&s("html_url", RELEASES_PAGE_URL), HostSet::Web).unwrap_or_else(|_| RELEASES_PAGE_URL.into());
    let mut assets = Vec::new();
    if let Some(Value::Array(raw)) = get(item, "assets").filter(|v| truthy(v)) {
        for a in raw.iter().filter(|a| a.is_object()) {
            let field = |key: &str| pytext::strip(&get_str_or(a, key, "")).to_string();
            let (asset_name, url) = (field("name"), field("browser_download_url"));
            if asset_name.is_empty() || url.is_empty() {
                continue;
            }
            let size = match get(a, "size").filter(|v| truthy(v)) {
                None => 0,
                Some(v) => py_int(v).map_or(0, |n| n.max(0) as u64),
            };
            assets.push(ReleaseAsset {
                name: asset_name,
                download_url: url,
                size,
                content_type: field("content_type"),
                digest: field("digest"),
            });
        }
    }
    ReleaseInfo {
        tag_name,
        version,
        name,
        body: s("body", ""),
        html_url,
        published_at: s("published_at", ""),
        prerelease: get_bool(item, "prerelease", false),
        draft: get_bool(item, "draft", false),
        assets,
    }
}

/// Newest first; unparseable versions last, in their original order.
pub fn sort_releases_newest_first(releases: Vec<ReleaseInfo>) -> Vec<ReleaseInfo> {
    let mut indexed: Vec<(usize, ReleaseInfo)> = releases.into_iter().enumerate().collect();
    indexed.sort_by(|(ia, a), (ib, b)| {
        let (pa, pb) = (parse_version(&a.version).is_some(), parse_version(&b.version).is_some());
        let by_version = match (pa, pb) {
            (true, true) => compare_versions(&b.version, &a.version).unwrap_or(0),
            (true, false) => -1,
            (false, true) => 1,
            _ => 0,
        };
        by_version.cmp(&0).then(ia.cmp(ib))
    });
    indexed.into_iter().map(|(_, r)| r).collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_release: Option<ReleaseInfo>,
    pub available_releases: Vec<ReleaseInfo>,
    pub update_available: bool,
    pub repo_slug: String,
    pub status_message: String,
}

/// Persisted update preferences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateSettings {
    pub repo_slug: String,
    pub include_prereleases: bool,
    pub check_on_startup: bool,
    #[serde(default)]
    pub auto_install: bool,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self { repo_slug: DEFAULT_REPO_SLUG.into(), include_prereleases: false, check_on_startup: false, auto_install: false }
    }
}

impl UpdateSettings {
    pub fn to_value(&self) -> Value {
        let mut v = json!({
            "repo_slug": self.repo_slug,
            "include_prereleases": self.include_prereleases,
            "check_on_startup": self.check_on_startup,
        });
        if self.auto_install {
            if let Some(obj) = v.as_object_mut() {
                obj.insert("auto_install".into(), json!(true));
            }
        }
        v
    }

    pub fn from_value(data: &Value) -> Self {
        let raw = get_str_or(data, "repo_slug", DEFAULT_REPO_SLUG);
        Self {
            repo_slug: validate_repo_slug(&raw).unwrap_or_else(|_| DEFAULT_REPO_SLUG.into()),
            include_prereleases: get_bool(data, "include_prereleases", false),
            check_on_startup: get_bool(data, "check_on_startup", false),
            auto_install: get_bool(data, "auto_install", false),
        }
    }
}

/// `settings.json`: the `updates` section (shared with the Python app) plus a `ui`
/// section of this app's preferences, which older versions ignore.
#[derive(Debug, Clone)]
pub struct SettingsStore {
    pub path: PathBuf,
}

impl Default for SettingsStore {
    fn default() -> Self {
        Self { path: app_data_file("settings.json") }
    }
}

static SETTINGS_LOCK: LazyLock<std::sync::Mutex<()>> = std::sync::LazyLock::new(|| std::sync::Mutex::new(()));

impl SettingsStore {
    fn raw(&self) -> Value {
        if !self.path.exists() {
            return json!({});
        }
        read_json(&self.path).ok().filter(Value::is_object).unwrap_or_else(|| json!({}))
    }

    pub fn load(&self) -> UpdateSettings {
        let raw = self.raw();
        match raw.get("updates") {
            Some(u) if u.is_object() => UpdateSettings::from_value(u),
            _ => UpdateSettings::from_value(&raw),
        }
    }

    pub fn save(&self, settings: &UpdateSettings) -> io::Result<()> {
        self.write_section("updates", settings.to_value())
    }

    /// This app's UI preferences (theme, last port, ...), `{}` if none.
    pub fn load_ui(&self) -> Value {
        self.raw().get("ui").filter(|v| v.is_object()).cloned().unwrap_or_else(|| json!({}))
    }

    pub fn save_ui(&self, ui: Value) -> io::Result<()> {
        self.write_section("ui", ui)
    }

    fn write_section(&self, key: &str, value: Value) -> io::Result<()> {
        let _guard = SETTINGS_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let raw = self.raw();
        let mut out = serde_json::Map::new();
        out.insert("schema_version".into(), json!(SETTINGS_SCHEMA_VERSION));
        let updates = match raw.get("updates") {
            Some(u) if u.is_object() => UpdateSettings::from_value(u),
            _ if raw.get("repo_slug").is_some() => UpdateSettings::from_value(&raw),
            _ => UpdateSettings::default(),
        };
        out.insert("updates".into(), updates.to_value());
        if let Some(ui) = raw.get("ui").filter(|v| v.is_object()) {
            out.insert("ui".into(), ui.clone());
        }
        out.insert(key.into(), value);
        write_atomic(&self.path, &pyjson::dumps_file(&Value::Object(out)), "settings_")
    }
}

// ----------------------------------------------------------------------
// Networking
// ----------------------------------------------------------------------

/// An HTTP response: status, headers (lowercase names) and a body stream.
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Box<dyn Read + Send>,
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

/// Sends one GET without following redirects. Swappable for tests.
pub trait HttpGet: Send + Sync {
    fn get(&self, url: &str, headers: &[(&str, String)], timeout: Duration) -> Result<HttpResponse, String>;
}

/// The real transport: ureq with the OS certificate store (SChannel on Windows).
pub struct UreqTransport;

impl HttpGet for UreqTransport {
    /// `timeout` is the request's total budget; connecting and every read are also bounded on their own.
    fn get(&self, url: &str, headers: &[(&str, String)], timeout: Duration) -> Result<HttpResponse, String> {
        ureq_get(url, headers, timeout, IDLE_TIMEOUT.min(timeout))
    }
}

/// One GET with a total budget of `total`, `CONNECT_TIMEOUT` (at most `total`) to connect, and
/// `idle` for the response headers and for each body read.
fn ureq_get(url: &str, headers: &[(&str, String)], total: Duration, idle: Duration) -> Result<HttpResponse, String> {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(total))
        .timeout_connect(Some(CONNECT_TIMEOUT.min(total)))
        .timeout_recv_response(Some(idle))
        .timeout_per_read(Some(idle))
        .tls_config(TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier).build())
        .build()
        .into();
    let mut req = agent.get(url);
    for (k, v) in headers {
        req = req.header(*k, v.as_str());
    }
    let resp = req.call().map_err(|e| e.to_string())?;
    let status = resp.status().as_u16();
    let hdrs = resp
        .headers()
        .iter()
        .map(|(k, v)| (k.as_str().to_ascii_lowercase(), v.to_str().unwrap_or("").to_string()))
        .collect();
    let body = resp.into_body().into_with_config().limit(u64::MAX).reader();
    Ok(HttpResponse { status, headers: hdrs, body: Box::new(body) })
}

fn join_location(current: &str, location: &str) -> String {
    let loc = pytext::strip(location);
    if loc.contains("://") {
        return loc.to_string();
    }
    if let Some(rest) = loc.strip_prefix("//") {
        return format!("https://{rest}");
    }
    let base_url = current.split(['?', '#']).next().unwrap_or(current);
    let origin_end = base_url.find("://").map(|i| i + 3).and_then(|s| base_url[s..].find('/').map(|j| s + j)).unwrap_or(base_url.len());
    if loc.starts_with('/') {
        format!("{}{loc}", &base_url[..origin_end])
    } else {
        let base = base_url.rfind('/').filter(|&i| i >= origin_end).map_or(base_url, |i| &base_url[..=i]);
        format!("{base}{loc}")
    }
}

/// GET that follows up to 10 redirects, validating every hop.
pub fn get_validated(transport: &dyn HttpGet, url: &str, headers: &[(&str, String)], timeout: Duration) -> Result<HttpResponse, GetError> {
    let mut current = url.to_string();
    for _ in 0..=MAX_REDIRECTS {
        let resp = transport.get(&current, headers, timeout).map_err(GetError::Network)?;
        if (300..400).contains(&resp.status) {
            if let Some(loc) = resp.header("location") {
                let next = join_location(&current, loc);
                validate_https_url(&next, HostSet::Download).map_err(GetError::Refused)?;
                current = next;
                continue;
            }
        }
        if resp.status >= 400 {
            return Err(GetError::Status(resp.status, resp.headers));
        }
        return Ok(resp);
    }
    Err(GetError::Network("too many redirects".into()))
}

#[derive(Debug)]
pub enum GetError {
    Network(String),
    Refused(UpdateError),
    Status(u16, Vec<(String, String)>),
}

/// Fetch non-draft releases from the GitHub Releases API.
pub fn fetch_releases(transport: &dyn HttpGet, repo_slug: &str, include_prereleases: bool) -> Result<Vec<ReleaseInfo>, UpdateError> {
    let slug = validate_repo_slug(if repo_slug.is_empty() { DEFAULT_REPO_SLUG } else { repo_slug })?;
    let url = format!("{GITHUB_API_BASE}/repos/{slug}/releases?per_page=20");
    let headers = [
        ("Accept", "application/vnd.github+json".to_string()),
        ("User-Agent", user_agent()),
        ("X-GitHub-Api-Version", "2022-11-28".to_string()),
    ];
    let resp = match get_validated(transport, &url, &headers, REQUEST_TIMEOUT) {
        Ok(r) => r,
        Err(GetError::Refused(e)) => return Err(e),
        Err(GetError::Network(e)) => return err(format!("Network error while checking updates: {e}")),
        Err(GetError::Status(404, _)) => return err(format!("Repository '{slug}' was not found or is private (HTTP 404).")),
        Err(GetError::Status(403, h)) => {
            let remaining = h.iter().find(|(k, _)| k == "x-ratelimit-remaining").map(|(_, v)| v.as_str());
            if remaining == Some("0") {
                return err("GitHub API rate limit exceeded. Try again later or open the Releases page.");
            }
            return err("GitHub API access denied (HTTP 403).");
        }
        Err(GetError::Status(code, _)) => return err(format!("GitHub API returned HTTP {code}.")),
    };
    let mut raw = Vec::new();
    resp.body
        .take(MAX_API_RESPONSE_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(|e| UpdateError(format!("Network error while checking updates: {e}")))?;
    if raw.len() as u64 > MAX_API_RESPONSE_BYTES {
        return err("GitHub Releases API response exceeded size limit.");
    }
    let payload: Value = std::str::from_utf8(&raw)
        .map_err(|e| e.to_string())
        .and_then(|t| serde_json::from_str(t).map_err(|e| e.to_string()))
        .map_err(|e| UpdateError(format!("Invalid JSON response from GitHub Releases API: {e}")))?;
    let Value::Array(items) = payload else {
        return err("Unexpected GitHub Releases API response format.");
    };
    Ok(items
        .iter()
        .filter(|i| i.is_object())
        .map(parse_release_item)
        .filter(|r| !r.draft && (include_prereleases || !r.prerelease))
        .collect())
}

/// Check GitHub Releases and compare against `current_version`.
pub fn check_for_updates(
    transport: &dyn HttpGet,
    current_version: &str,
    repo_slug: &str,
    include_prereleases: bool,
) -> Result<UpdateCheckResult, UpdateError> {
    let slug = validate_repo_slug(if repo_slug.is_empty() { DEFAULT_REPO_SLUG } else { repo_slug })?;
    let releases = fetch_releases(transport, &slug, include_prereleases)?;
    if releases.is_empty() {
        return Ok(UpdateCheckResult {
            current_version: current_version.into(),
            latest_release: None,
            available_releases: Vec::new(),
            update_available: false,
            status_message: format!("No releases published on {slug} yet."),
            repo_slug: slug,
        });
    }
    let sorted = sort_releases_newest_first(releases);
    let latest = sorted[0].clone();
    let update_available = is_newer_version(&latest.version, current_version);
    let status_message = if update_available {
        format!("Update available: v{} (installed: v{current_version})", latest.version)
    } else {
        format!("You are up to date (v{current_version})")
    };
    Ok(UpdateCheckResult {
        current_version: current_version.into(),
        latest_release: Some(latest),
        available_releases: sorted,
        update_available,
        repo_slug: slug,
        status_message,
    })
}

fn safe_file_name(name: &str) -> Result<String, UpdateError> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    if base.is_empty()
        || base == "."
        || base == ".."
        || base.starts_with(['.', ' '])
        || base.ends_with(['.', ' '])
        || base.chars().any(|c| c.is_control() || matches!(c, ':' | '<' | '>' | '"' | '|' | '?' | '*'))
    {
        return err(format!("Invalid asset filename: {}", pytext::repr(name)));
    }
    let stem = base.split('.').next().unwrap_or("").to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    ) {
        return err(format!("Invalid asset filename: {}", pytext::repr(name)));
    }
    Ok(base.to_string())
}

/// Accept only a download URL that belongs to the configured repository: a
/// `github.com/{slug}/releases/download/...` link or an `api.github.com/repos/{slug}/releases/assets/...` link.
pub fn validate_release_download_url(url: &str, repo_slug: &str) -> Result<(), UpdateError> {
    let slug = validate_repo_slug(repo_slug)?.to_lowercase();
    let checked = validate_https_url(url, HostSet::Download)?;
    let rest = checked
        .get(8..)
        .filter(|_| checked.len() >= 8 && checked[..8].eq_ignore_ascii_case("https://"))
        .unwrap_or(&checked);
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let raw_path = path.split(['?', '#']).next().unwrap_or("");
    let path_lower = raw_path.to_lowercase();
    let host_lower = host.to_ascii_lowercase();
    let host_clean = host_lower.strip_suffix(":443").unwrap_or(&host_lower).trim_end_matches('.');
    let ok = !raw_path.contains('\\')
        && !path_lower.contains("%2e")
        && !path_lower.contains("%2f")
        && !path_lower.contains("%5c")
        && !path_lower.split('/').any(|seg| seg == "..")
        && match host_clean {
            "github.com" => path_lower.strip_prefix(&format!("{slug}/releases/download/")).is_some_and(|r| !r.is_empty()),
            "api.github.com" => path_lower.strip_prefix(&format!("repos/{slug}/releases/assets/")).is_some_and(|r| !r.is_empty()),
            _ => false,
        };
    if ok {
        Ok(())
    } else {
        err(format!("Refusing a download URL outside {slug}'s releases: {}", pytext::repr(url)))
    }
}

/// Download an asset over HTTPS into `dest_dir`, checking GitHub's SHA-256 digest.
/// `progress(downloaded, total)` is called per chunk; set `cancel` to stop.
pub fn download_release_asset(
    transport: &dyn HttpGet,
    asset: &ReleaseAsset,
    dest_dir: &Path,
    progress: &mut dyn FnMut(u64, u64),
    cancel: &AtomicBool,
    max_bytes: u64,
) -> Result<PathBuf, UpdateError> {
    let url = validate_https_url(&asset.download_url, HostSet::Download)?;
    let name = safe_file_name(&asset.name)?;
    fs::create_dir_all(dest_dir).map_err(|e| UpdateError(format!("Download failed: {e}")))?;
    let resolved_dest = resolve_path(dest_dir);
    let final_path = dest_dir.join(&name);
    if !resolve_path(&final_path).starts_with(&resolved_dest) {
        return err(format!("Invalid asset filename: {}", pytext::repr(&asset.name)));
    }
    let part_path = dest_dir.join(format!("{name}.part"));
    let result = (|| -> Result<PathBuf, UpdateError> {
        let headers = [("Accept", "application/octet-stream".to_string()), ("User-Agent", user_agent())];
        let resp = match get_validated(transport, &url, &headers, DOWNLOAD_TIMEOUT) {
            Ok(r) => r,
            Err(GetError::Refused(e)) => return Err(e),
            Err(GetError::Network(e)) => return err(format!("Download failed: {e}")),
            Err(GetError::Status(code, _)) => return err(format!("Download failed with HTTP {code}.")),
        };
        let mut total = asset.size;
        if total == 0 {
            if let Some(len) = resp.header("content-length").filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())) {
                total = len.parse().unwrap_or(0);
            }
        }
        if total > max_bytes {
            return err(format!("Asset {name} exceeds maximum allowed download size ({max_bytes} bytes)."));
        }
        let mut out = fs::File::create(&part_path).map_err(|e| UpdateError(format!("Download failed: {e}")))?;
        let mut hasher = Sha256::new();
        let mut body = resp.body;
        let mut buf = vec![0u8; 65536];
        let mut downloaded = 0u64;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return err("Download cancelled.");
            }
            let n = body.read(&mut buf).map_err(|e| UpdateError(format!("Download failed: {e}")))?;
            if n == 0 {
                break;
            }
            downloaded += n as u64;
            if downloaded > max_bytes {
                return err(format!("Download of {name} exceeded maximum allowed size ({max_bytes} bytes)."));
            }
            out.write_all(&buf[..n]).map_err(|e| UpdateError(format!("Download failed: {e}")))?;
            hasher.update(&buf[..n]);
            progress(downloaded, total);
        }
        out.sync_all().map_err(|e| UpdateError(format!("Download failed: {e}")))?;
        drop(out);
        let digest = pytext::strip(&asset.digest);
        if digest.to_lowercase().starts_with("sha256:") {
            let expected = pytext::strip(&digest[7..]).to_lowercase();
            if !SHA256_HEX_RE.is_match(&expected) {
                return err(format!("Invalid SHA-256 digest format for {name}."));
            }
            let actual: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
            if actual != expected {
                return err(format!("SHA-256 checksum mismatch for {name}: expected {expected}, got {actual}"));
            }
        }
        fs::rename(&part_path, &final_path).map_err(|e| UpdateError(format!("Download failed: {e}")))?;
        Ok(final_path.clone())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&part_path);
    }
    result
}

/// True if `name` is exactly the app's executable name, `COMBoardDiff.exe` (any case).
pub fn is_app_exe_name(name: &str) -> bool {
    name.eq_ignore_ascii_case(APP_EXE_NAME)
}

/// The release assets Install & Restart accepts: the app's own `COMBoardDiff.exe`, or a `.zip`
/// that `extract_exe_from_zip` searches for it. Any other executable (an installer, a driver) is
/// refused, so it can never replace the app; `Download…` still saves such assets.
pub fn check_installable_asset_name(name: &str) -> Result<(), UpdateError> {
    if is_app_exe_name(name) || name.to_ascii_lowercase().ends_with(".zip") {
        return Ok(());
    }
    err(format!("Only {APP_EXE_NAME} (or a .zip containing it) can be installed; use Download… for {}.", pytext::repr(name)))
}

/// Extract the app's `COMBoardDiff.exe` from a release zip (no Zip Slip: only the file name is used).
/// An archive without it is refused rather than installing some other executable.
pub fn extract_exe_from_zip(zip_path: &Path, dest_dir: &Path, max_bytes: u64) -> Result<PathBuf, UpdateError> {
    let fail = |e: &dyn std::fmt::Display| UpdateError(format!("Could not read update archive: {e}"));
    fs::create_dir_all(dest_dir).map_err(|e| fail(&e))?;
    let file = fs::File::open(zip_path).map_err(|e| fail(&e))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| fail(&e))?;
    if archive.len() > 10_000 {
        return err("Archive contains too many entries.");
    }
    let base = |n: &str| n.rsplit(['/', '\\']).next().unwrap_or("").to_string();
    let mut found = None;
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(|e| fail(&e))?;
        if !entry.is_dir() && is_app_exe_name(&base(entry.name())) {
            found = Some((i, entry.name().to_string(), entry.size()));
            break;
        }
    }
    let zip_name = zip_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let Some((idx, entry_name, size)) = found else {
        return err(format!("No {APP_EXE_NAME} found inside archive '{zip_name}'."));
    };
    if size > max_bytes {
        return err(format!("Archive entry '{entry_name}' exceeds maximum allowed size ({max_bytes} bytes)."));
    }
    let safe = safe_file_name(&base(&entry_name)).map_err(|_| UpdateError(format!("Invalid executable entry in archive: {}", pytext::repr(&entry_name))))?;
    let target = dest_dir.join(&safe);
    if !resolve_path(&target).starts_with(resolve_path(dest_dir)) {
        return err(format!("Invalid executable entry in archive: {}", pytext::repr(&entry_name)));
    }
    let part = dest_dir.join(format!("{safe}.part"));
    let result = (|| -> Result<PathBuf, UpdateError> {
        let mut src = archive.by_index(idx).map_err(|e| fail(&e))?;
        let mut out = fs::File::create(&part).map_err(|e| fail(&e))?;
        let mut buf = vec![0u8; 65536];
        let mut written = 0u64;
        loop {
            let n = src.read(&mut buf).map_err(|e| fail(&e))?;
            if n == 0 {
                break;
            }
            written += n as u64;
            if written > max_bytes {
                return err(format!("Extracted executable '{safe}' exceeded maximum allowed size ({max_bytes} bytes)."));
            }
            out.write_all(&buf[..n]).map_err(|e| fail(&e))?;
        }
        drop(out);
        fs::rename(&part, &target).map_err(|e| fail(&e))?;
        Ok(target.clone())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&part);
    }
    result
}

/// `%LOCALAPPDATA%\COMBoardDiff\updates` (shared with the Python app).
pub fn default_updates_dir() -> PathBuf {
    match std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        Some(d) => PathBuf::from(d).join("COMBoardDiff").join("updates"),
        None => std::env::temp_dir().join("COMBoardDiff-updates"),
    }
}

/// True if this process can create and delete a file in `path`.
pub fn can_write_directory(path: &Path) -> bool {
    if fs::create_dir_all(path).is_err() {
        return false;
    }
    let probe = path.join(format!(".write_probe_{}", crate::workflow::new_id()));
    match fs::File::create(&probe) {
        Ok(f) => {
            drop(f);
            fs::remove_file(&probe).is_ok()
        }
        Err(_) => false,
    }
}

/// The backup the swap script leaves next to `target_exe`; the new version deletes it once it starts.
pub fn update_backup_path(target_exe: &Path) -> PathBuf {
    let mut name = target_exe.as_os_str().to_os_string();
    name.push(".bak");
    PathBuf::from(name)
}

/// Delete the previous version kept by the last self-update (call once the app has started).
pub fn remove_update_backup(current_exe: &Path) -> io::Result<()> {
    match fs::remove_file(update_backup_path(current_exe)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// A .bat that waits for `pid` to exit, replaces `target_exe` and relaunches it.
///
/// * If the app is still running after ~30 s, nothing is replaced or relaunched.
/// * The old exe is moved to `<target>.bak` first; if that fails the swap is abandoned and the
///   untouched old exe is relaunched.
/// * The copy is verified byte for byte (`fc /B`). On failure the partial file is removed and the
///   backup restored, and the app is relaunched only if the restore worked: a truncated exe is never started.
/// * The backup is kept for the new version to delete when it starts (`remove_update_backup`).
/// * Every exit path removes `cleanup_dir` and the script itself.
///
/// System tools, `chcp.com` included, are called by their `%SystemRoot%\System32` path (`chcp` runs before
/// `SYS` is set, so it spells the path out); the script also runs with System32 as its working directory.
pub fn build_windows_update_script(pid: i64, source_exe: &Path, target_exe: &Path, cleanup_dir: Option<&Path>) -> Result<String, UpdateError> {
    if pid <= 0 {
        return err(format!("Invalid process ID for update script: {pid}"));
    }
    let src = validate_batch_path(source_exe, "source_exe")?;
    let dst = validate_batch_path(target_exe, "target_exe")?;
    let bak = format!("{dst}.bak");
    let dst_dir = Path::new(&dst).parent().map_or_else(|| dst.clone(), |d| d.to_string_lossy().into_owned());
    let mut cleanup_line = String::new();
    if let Some(dir) = cleanup_dir {
        let resolved = resolve_path(dir);
        if resolved.parent().is_none() {
            return err("Refusing to clean up a filesystem root directory.");
        }
        let cleanup = validate_batch_path(&resolved, "cleanup_dir")?;
        cleanup_line = format!("rmdir /S /Q \"{cleanup}\" >nul 2>&1\r\n");
    }
    Ok([
        "@echo off\r\n".to_string(),
        "\"%SystemRoot%\\System32\\chcp.com\" 65001 >nul\r\n".into(),
        "setlocal\r\n".into(),
        format!("set \"PID={pid}\"\r\n"),
        format!("set \"SRC={src}\"\r\n"),
        format!("set \"DST={dst}\"\r\n"),
        format!("set \"BAK={bak}\"\r\n"),
        format!("set \"DIR={dst_dir}\"\r\n"),
        "set \"SYS=%SystemRoot%\\System32\"\r\n".into(),
        "set /a COUNT=0\r\n".into(),
        ":wait_loop\r\n".into(),
        "\"%SYS%\\tasklist.exe\" /FI \"PID eq %PID%\" 2>nul | \"%SYS%\\findstr.exe\" /R /C:\" %PID% \" >nul\r\n".into(),
        "if not errorlevel 1 (\r\n".into(),
        "    set /a COUNT+=1\r\n".into(),
        "    if %COUNT% GEQ 30 goto done\r\n".into(),
        "    \"%SYS%\\PING.EXE\" -n 2 127.0.0.1 >nul\r\n".into(),
        "    goto wait_loop\r\n".into(),
        ")\r\n".into(),
        "if exist \"%BAK%\" del /F /Q \"%BAK%\" >nul 2>&1\r\n".into(),
        "if exist \"%DST%\" (\r\n".into(),
        "    move /Y \"%DST%\" \"%BAK%\" >nul 2>&1\r\n".into(),
        "    if errorlevel 1 goto relaunch\r\n".into(),
        ")\r\n".into(),
        "copy /Y \"%SRC%\" \"%DST%\" >nul 2>&1\r\n".into(),
        "if errorlevel 1 goto rollback\r\n".into(),
        "\"%SYS%\\fc.exe\" /B \"%SRC%\" \"%DST%\" >nul 2>&1\r\n".into(),
        "if errorlevel 1 goto rollback\r\n".into(),
        "goto relaunch\r\n".into(),
        ":rollback\r\n".into(),
        "del /F /Q \"%DST%\" >nul 2>&1\r\n".into(),
        "if not exist \"%BAK%\" goto done\r\n".into(),
        "move /Y \"%BAK%\" \"%DST%\" >nul 2>&1\r\n".into(),
        "if errorlevel 1 goto done\r\n".into(),
        ":relaunch\r\n".into(),
        "start \"\" /D \"%DIR%\" \"%DST%\"\r\n".into(),
        ":done\r\n".into(),
        cleanup_line,
        "del /F /Q \"%~f0\" >nul 2>&1\r\n".into(),
    ]
    .concat())
}

/// The folder the update script runs in: `%SystemRoot%\System32`, so nothing the script starts by a bare
/// name can be picked up from a user-writable working directory.
#[cfg(windows)]
fn system32_dir() -> PathBuf {
    std::env::var_os("SystemRoot")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join("System32")
}

/// Write and start the detached self-update script; the caller should then exit.
///
/// The script is written next to `target_exe` (a folder the caller has checked it can write, and which
/// is protected when the app is installed somewhere only an administrator can write). Callers should
/// stage `source_exe` there too: a script or staged exe in a user-writable folder could be swapped by an
/// unprivileged process before an elevated script runs it.
pub fn launch_windows_self_update(source_exe: &Path, target_exe: &Path, cleanup_dir: Option<&Path>) -> Result<PathBuf, UpdateError> {
    let (src, dst) = (resolve_path(source_exe), resolve_path(target_exe));
    let is_exe = |p: &Path| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"));
    if !is_exe(&src) || !is_exe(&dst) {
        return err("Self-update source and target must both be .exe files.");
    }
    let script = build_windows_update_script(i64::from(std::process::id()), &src, &dst, cleanup_dir)?;
    let dir = dst.parent().map(Path::to_path_buf).ok_or_else(|| UpdateError("Could not prepare the update: no target folder.".into()))?;
    let bat = dir.join(format!("apply_update_{}.bat", crate::workflow::new_id()));
    validate_batch_path(&bat, "update_script")?;
    fs::write(&bat, script).map_err(|e| UpdateError(format!("Could not prepare the update: {e}")))?;
    #[cfg(windows)]
    let (cmd_exe, work_dir) = (system32_dir().join("cmd.exe"), system32_dir());
    #[cfg(not(windows))]
    let (cmd_exe, work_dir) = (PathBuf::from("cmd.exe"), dir.clone());
    let mut cmd = std::process::Command::new(&cmd_exe);
    cmd.arg("/d").arg("/c").arg(&bat).current_dir(&work_dir);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // A hidden console, NOT DETACHED_PROCESS: without any console the script's
        // `tasklist | findstr` wait never returns, so the swap never happened (the
        // v0.1.0 Python updater had this bug). CREATE_NEW_PROCESS_GROUP keeps the
        // script independent of the app's console signals once the app exits.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }
    if let Err(e) = cmd.spawn() {
        let _ = fs::remove_file(&bat);
        return err(format!("Could not start the update: {e}"));
    }
    Ok(bat)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead;
    use std::net::TcpListener;
    use std::thread;

    /// Serve one response whose body arrives in `chunks`, each after its delay.
    fn serve(chunks: Vec<(Duration, &'static [u8])>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/asset", listener.local_addr().unwrap());
        thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut reader = io::BufReader::new(sock.try_clone().unwrap());
            let mut line = String::new();
            while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                line.clear();
            }
            let len: usize = chunks.iter().map(|(_, c)| c.len()).sum();
            let _ = write!(sock, "HTTP/1.1 200 OK\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n");
            for (delay, chunk) in chunks {
                thread::sleep(delay);
                if sock.write_all(chunk).and_then(|()| sock.flush()).is_err() {
                    return;
                }
            }
        });
        url
    }

    /// COR-UPD-5: a body that keeps trickling in may take longer than the idle bound in total.
    #[test]
    fn slow_but_steady_body_outlives_the_idle_timeout() {
        let gap = Duration::from_millis(250);
        let url = serve(vec![(gap, b"ab"), (gap, b"cd"), (gap, b"ef"), (gap, b"gh")]);
        let resp = ureq_get(&url, &[], Duration::from_secs(20), Duration::from_millis(700)).unwrap();
        let mut body = String::new();
        resp.body.take(64).read_to_string(&mut body).unwrap();
        assert_eq!(body, "abcdefgh");
    }

    /// ...while a stalled body still fails after the idle bound, long before the total budget.
    #[test]
    fn stalled_body_fails_after_the_idle_timeout() {
        let url = serve(vec![(Duration::ZERO, b"ab"), (Duration::from_secs(5), b"cd")]);
        let started = std::time::Instant::now();
        let resp = ureq_get(&url, &[], Duration::from_secs(60), Duration::from_millis(400)).unwrap();
        let mut body = Vec::new();
        assert!(resp.body.take(64).read_to_end(&mut body).is_err());
        assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
    }
}
