//! Online update checker (RelayHub default, GitHub Releases preserved), SHA256 verifier,
//! and atomic Windows portable EXE swapper.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Once};
use std::time::Duration;

pub const DEFAULT_UPDATE_PROVIDER: &str = "relayhub";
pub const DEFAULT_RELAYHUB_BASE_URL: &str = "https://sz.nglsls.site/ae/dashbord";
pub const DEFAULT_RELAYHUB_APP_SLUG: &str = "lumenhid";
pub const DEFAULT_RELAYHUB_CHANNEL: &str = "stable";
pub const DEFAULT_RELAYHUB_ALLOWED_HOST: &str = "sz.nglsls.site";
pub const DEFAULT_GITHUB_REPO: &str = "NGLS-ls/LumenHID";
pub const CURRENT_APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_INSTALLER_BYTES: u64 = 500 * 1024 * 1024;

static CRYPTO_INIT: Once = Once::new();
static UPDATE_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

struct UpdateBusyGuard;

impl Drop for UpdateBusyGuard {
    fn drop(&mut self) {
        UPDATE_IN_PROGRESS.store(false, Ordering::Release);
    }
}

pub type ProgressCallback = Arc<dyn Fn(UpdateProgress) + Send + Sync>;

fn default_update_provider() -> String {
    DEFAULT_UPDATE_PROVIDER.to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct UpdaterConfigFile {
    #[serde(default = "default_update_provider")]
    provider: String,
    #[serde(default)]
    relayhub_base_url: Option<String>,
    #[serde(default)]
    relayhub_app_slug: Option<String>,
    #[serde(default)]
    relayhub_channel: Option<String>,
    #[serde(default)]
    repo: String,
    #[serde(default)]
    github_token: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdaterSettingsView {
    pub current_version: String,
    pub provider: String,
    pub relayhub_base_url: String,
    pub relayhub_app_slug: String,
    pub relayhub_channel: String,
    pub repo: String,
    pub has_token: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_version: Option<String>,
    pub tag_name: Option<String>,
    pub has_update: bool,
    #[serde(default = "default_update_provider")]
    pub provider: String,
    #[serde(default)]
    pub status: String,
    pub repo: String,
    pub has_token: bool,
    pub release_title: Option<String>,
    pub release_notes: Option<String>,
    pub release_url: Option<String>,
    pub published_at: Option<String>,
    pub asset_name: Option<String>,
    pub asset_size: Option<u64>,
    pub download_url: Option<String>,
    pub api_asset_url: Option<String>,
    pub checksum_url: Option<String>,
    pub checksum_api_url: Option<String>,
    #[serde(default)]
    pub expected_sha256: Option<String>,
    pub auth_required: bool,
    pub detail: String,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Deserialize)]
pub struct RelayHubAsset {
    pub filename: String,
    #[serde(default)]
    pub size_bytes: u64,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub platform: String,
    #[serde(default)]
    pub arch: String,
    #[serde(default)]
    pub install_mode: String,
    #[serde(default)]
    pub download_url: String,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Deserialize)]
pub struct RelayHubUpdateResponse {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub has_update: bool,
    #[serde(default)]
    pub channel: String,
    #[serde(default)]
    pub latest_version: String,
    #[serde(default)]
    pub tag_name: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub release_notes: String,
    #[serde(default)]
    pub published_at: String,
    #[serde(default)]
    pub sha256sums_url: String,
    #[serde(default)]
    pub matched_asset: Option<RelayHubAsset>,
    #[serde(default)]
    pub assets: Vec<RelayHubAsset>,
    #[serde(default)]
    pub error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateProgress {
    pub stage: String,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub percent: u8,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateApplyResult {
    pub will_restart: bool,
    pub staged_path: String,
    pub detail: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GitHubReleaseAsset {
    pub name: String,
    pub url: String,
    pub browser_download_url: String,
    pub size: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GitHubRelease {
    pub tag_name: String,
    pub name: Option<String>,
    pub body: Option<String>,
    pub html_url: String,
    pub published_at: Option<String>,
    #[allow(dead_code)]
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub assets: Vec<GitHubReleaseAsset>,
}

/// Validates an updater provider identifier (`relayhub` or `github`).
pub fn normalize_provider(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "github" => "github".to_string(),
        _ => "relayhub".to_string(),
    }
}

/// Validates that a URL uses HTTPS, carries no userinfo, and strictly matches `allowed_host`.
pub fn is_allowed_https_host(raw_url: &str, allowed_host: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(raw_url.trim()) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    parsed
        .host_str()
        .is_some_and(|h| h.eq_ignore_ascii_case(allowed_host))
}

/// Validates a RelayHub download/API URL against the pinned RelayHub host.
pub fn is_allowed_relayhub_url(raw_url: &str) -> bool {
    is_allowed_https_host(raw_url, DEFAULT_RELAYHUB_ALLOWED_HOST)
}

/// Validates a RelayHub app slug (`[a-z0-9][a-z0-9_-]*`).
pub fn validate_relayhub_slug(raw: &str) -> Result<String, String> {
    let slug = raw.trim().to_ascii_lowercase();
    if slug.is_empty()
        || !slug
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        || slug.starts_with('-')
        || slug.starts_with('_')
    {
        return Err("RelayHub 应用标识无效，仅支持小写字母、数字、- 和 _".to_string());
    }
    Ok(slug)
}

/// Validates a RelayHub release channel.
pub fn normalize_channel(raw: &str) -> String {
    let ch = raw.trim().to_ascii_lowercase();
    match ch.as_str() {
        "beta" | "nightly" | "stable" => ch,
        _ => DEFAULT_RELAYHUB_CHANNEL.to_string(),
    }
}

/// Extracts URL host cleanly for external link validation.
pub fn is_allowed_external_link(raw_url: &str) -> bool {
    is_allowed_https_host(raw_url, DEFAULT_RELAYHUB_ALLOWED_HOST)
        || is_allowed_https_host(raw_url, "github.com")
}

/// Validates a `owner/repo` slug strictly to avoid URL injection or path traversal.
pub fn validate_repo_slug(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let parts: Vec<&str> = trimmed.split('/').collect();
    if parts.len() != 2 {
        return Err("仓库格式必须为 owner/repo，例如 NGLS-ls/LumenHID".to_string());
    }
    for part in &parts {
        if part.is_empty()
            || *part == "."
            || *part == ".."
            || part.contains("..")
            || !part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
        {
            return Err("仓库名称包含非法字符，仅支持英文字母、数字、-、_、.".to_string());
        }
    }
    Ok(format!("{}/{}", parts[0], parts[1]))
}

/// Parses `v1.2.3`, `1.2`, or `v1.2.3-beta.1+build` into `((major, minor, patch), prerelease)`.
pub fn parse_semver(raw: &str) -> Option<((u64, u64, u64), Option<String>)> {
    let stripped = raw.trim().trim_start_matches(['v', 'V']);
    if stripped.is_empty() {
        return None;
    }
    let without_build = stripped.split('+').next().unwrap_or(stripped);
    let (core, pre) = match without_build.split_once('-') {
        Some((c, p)) if !p.is_empty() => (c, Some(p.to_string())),
        Some((c, _)) => (c, None),
        None => (without_build, None),
    };
    let nums: Vec<&str> = core.split('.').collect();
    if !(2..=3).contains(&nums.len()) {
        return None;
    }
    let major = nums[0].parse::<u64>().ok()?;
    let minor = nums[1].parse::<u64>().ok()?;
    let patch = if nums.len() == 3 {
        nums[2].parse::<u64>().ok()?
    } else {
        0
    };
    Some(((major, minor, patch), pre))
}

/// Returns `true` only if `latest` is strictly newer than `current`.
pub fn is_newer_version(current: &str, latest: &str) -> bool {
    let Some((cur_ver, cur_pre)) = parse_semver(current) else {
        return false;
    };
    let Some((lat_ver, lat_pre)) = parse_semver(latest) else {
        return false;
    };
    if lat_ver != cur_ver {
        return lat_ver > cur_ver;
    }
    matches!((cur_pre.is_some(), lat_pre.is_none()), (true, true))
}

/// Selects the portable EXE asset (`LumenHID.exe` preferred) and optional `SHA256SUMS.txt`.
pub fn select_release_assets(
    assets: &[GitHubReleaseAsset],
) -> (Option<&GitHubReleaseAsset>, Option<&GitHubReleaseAsset>) {
    let exe = assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("lumenhid.exe"))
        .or_else(|| {
            assets
                .iter()
                .find(|a| a.name.to_ascii_lowercase().ends_with(".exe"))
        });
    let sha = assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("sha256sums.txt"));
    (exe, sha)
}

/// Extracts lowercase 64-hex SHA256 digest for `asset_name` from `SHA256SUMS.txt`.
pub fn parse_sha256_for_asset(sums_text: &str, asset_name: &str) -> Option<String> {
    let target_lower = asset_name.trim().to_ascii_lowercase();
    for raw_line in sums_text.trim_start_matches('\u{feff}').lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(file_part) = parts.next() else {
            continue;
        };
        if hash.len() != 64 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        let clean_name = file_part
            .trim_start_matches('*')
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(file_part)
            .to_ascii_lowercase();
        if clean_name == target_lower {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

/// Streams a local file in 64 KiB chunks and returns its lowercase SHA256 hex digest.
pub fn compute_sha256_hex(path: &Path) -> Result<String, String> {
    let mut file = fs::File::open(path).map_err(|e| format!("打开待校验文件失败: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("读取文件计算 SHA256 失败: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
}

fn updater_config_path(data_dir: &Path) -> PathBuf {
    data_dir.join("updater.json")
}

#[derive(Debug, Clone)]
struct EffectiveUpdaterConfig {
    provider: String,
    relayhub_base_url: String,
    relayhub_app_slug: String,
    relayhub_channel: String,
    repo: String,
    github_token: Option<String>,
}

fn load_effective_config_full(data_dir: &Path) -> EffectiveUpdaterConfig {
    let cfg_path = updater_config_path(data_dir);
    let parsed = fs::read_to_string(&cfg_path)
        .ok()
        .and_then(|s| serde_json::from_str::<UpdaterConfigFile>(&s).ok())
        .unwrap_or_default();

    let provider = std::env::var("LUMENHID_UPDATE_PROVIDER")
        .ok()
        .map(|p| normalize_provider(&p))
        .unwrap_or_else(|| normalize_provider(&parsed.provider));

    let relayhub_base_url = parsed
        .relayhub_base_url
        .as_deref()
        .map(str::trim)
        .filter(|u| is_allowed_relayhub_url(u))
        .map(|u| u.trim_end_matches('/').to_string())
        .unwrap_or_else(|| DEFAULT_RELAYHUB_BASE_URL.to_string());

    let relayhub_app_slug = parsed
        .relayhub_app_slug
        .as_deref()
        .and_then(|s| validate_relayhub_slug(s).ok())
        .unwrap_or_else(|| DEFAULT_RELAYHUB_APP_SLUG.to_string());

    let relayhub_channel = parsed
        .relayhub_channel
        .as_deref()
        .map(normalize_channel)
        .unwrap_or_else(|| DEFAULT_RELAYHUB_CHANNEL.to_string());

    let repo = validate_repo_slug(&parsed.repo)
        .unwrap_or_else(|_| DEFAULT_GITHUB_REPO.to_string());

    let saved_token = parsed
        .github_token
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());

    let github_token = saved_token.or_else(|| {
        std::env::var("LUMENHID_GITHUB_TOKEN")
            .ok()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
    });

    EffectiveUpdaterConfig {
        provider,
        relayhub_base_url,
        relayhub_app_slug,
        relayhub_channel,
        repo,
        github_token,
    }
}

pub fn get_updater_settings(data_dir: &Path) -> UpdaterSettingsView {
    let cfg = load_effective_config_full(data_dir);
    UpdaterSettingsView {
        current_version: CURRENT_APP_VERSION.to_string(),
        provider: cfg.provider,
        relayhub_base_url: cfg.relayhub_base_url,
        relayhub_app_slug: cfg.relayhub_app_slug,
        relayhub_channel: cfg.relayhub_channel,
        repo: cfg.repo,
        has_token: cfg.github_token.is_some(),
    }
}

pub fn save_updater_settings(
    data_dir: &Path,
    repo: &str,
    github_token: Option<String>,
    clear_token: bool,
) -> Result<UpdaterSettingsView, String> {
    save_updater_settings_full(data_dir, None, None, None, None, Some(repo), github_token, clear_token)
}

#[allow(clippy::too_many_arguments)]
pub fn save_updater_settings_full(
    data_dir: &Path,
    provider: Option<&str>,
    relayhub_base_url: Option<&str>,
    relayhub_app_slug: Option<&str>,
    relayhub_channel: Option<&str>,
    repo: Option<&str>,
    github_token: Option<String>,
    clear_token: bool,
) -> Result<UpdaterSettingsView, String> {
    let cfg_path = updater_config_path(data_dir);
    let existing = fs::read_to_string(&cfg_path)
        .ok()
        .and_then(|s| serde_json::from_str::<UpdaterConfigFile>(&s).ok())
        .unwrap_or_default();

    let next_provider = provider
        .map(normalize_provider)
        .unwrap_or_else(|| normalize_provider(&existing.provider));

    let next_base = match relayhub_base_url {
        Some(raw) if !raw.trim().is_empty() => {
            let trimmed = raw.trim().trim_end_matches('/');
            if !is_allowed_relayhub_url(trimmed) {
                return Err("RelayHub 地址必须为受信任域名下的 HTTPS URL".to_string());
            }
            Some(trimmed.to_string())
        }
        _ => existing.relayhub_base_url,
    };

    let next_slug = match relayhub_app_slug {
        Some(raw) if !raw.trim().is_empty() => Some(validate_relayhub_slug(raw)?),
        _ => existing.relayhub_app_slug,
    };

    let next_channel = match relayhub_channel {
        Some(raw) if !raw.trim().is_empty() => Some(normalize_channel(raw)),
        _ => existing.relayhub_channel,
    };

    let valid_repo = match repo {
        Some(r) if !r.trim().is_empty() => validate_repo_slug(r)?,
        _ => validate_repo_slug(&existing.repo)
            .unwrap_or_else(|_| DEFAULT_GITHUB_REPO.to_string()),
    };

    let existing_token = existing
        .github_token
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());

    let next_token = if clear_token {
        None
    } else if let Some(raw) = github_token {
        let trimmed = raw.trim().to_string();
        if trimmed.is_empty() {
            existing_token
        } else {
            Some(trimmed)
        }
    } else {
        existing_token
    };

    let file_cfg = UpdaterConfigFile {
        provider: next_provider,
        relayhub_base_url: next_base,
        relayhub_app_slug: next_slug,
        relayhub_channel: next_channel,
        repo: valid_repo,
        github_token: next_token,
    };
    let json = serde_json::to_vec_pretty(&file_cfg).map_err(|e| e.to_string())?;
    let tmp_path = data_dir.join("updater.json.tmp");
    fs::write(&tmp_path, &json).map_err(|e| format!("写入更新配置失败: {e}"))?;
    if cfg_path.exists() {
        let _ = fs::remove_file(&cfg_path);
    }
    fs::rename(&tmp_path, &cfg_path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        format!("保存更新配置失败: {e}")
    })?;

    Ok(get_updater_settings(data_dir))
}

fn ensure_crypto_provider() {
    CRYPTO_INIT.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// Walks the `std::error::Error::source()` chain so transport failures reveal their root cause.
pub fn format_error_chain(err: &(dyn std::error::Error + 'static)) -> String {
    let mut parts = vec![err.to_string()];
    let mut current = err.source();
    while let Some(src) = current {
        let msg = src.to_string();
        if !parts.last().is_some_and(|prev| prev == &msg) {
            parts.push(msg);
        }
        current = src.source();
    }
    parts.join(" -> ")
}

fn build_http_client(timeout: Duration) -> Result<reqwest::Client, String> {
    ensure_crypto_provider();
    reqwest::Client::builder()
        .user_agent(format!("LumenHID/{CURRENT_APP_VERSION}"))
        .connect_timeout(Duration::from_secs(15))
        .timeout(timeout)
        .pool_max_idle_per_host(0)
        .build()
        .map_err(|e| format!("初始化 HTTPS 客户端失败: {}", format_error_chain(&e)))
}

async fn send_get_with_retry<F>(make_req: F, label: &str) -> Result<reqwest::Response, String>
where
    F: Fn() -> reqwest::RequestBuilder,
{
    let backoffs_ms = [500u64, 1200u64];
    for attempt in 0..=backoffs_ms.len() {
        match make_req().send().await {
            Ok(resp) => return Ok(resp),
            Err(err) => {
                if let Some(&delay_ms) = backoffs_ms.get(attempt) {
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                } else {
                    return Err(format!("{label}: {}", format_error_chain(&err)));
                }
            }
        }
    }
    unreachable!()
}

fn apply_github_api_headers(
    req: reqwest::RequestBuilder,
    token: Option<&str>,
) -> reqwest::RequestBuilder {
    let mut r = req
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28");
    if let Some(t) = token {
        r = r.bearer_auth(t);
    }
    r
}

pub fn select_relayhub_asset(resp: &RelayHubUpdateResponse) -> Option<&RelayHubAsset> {
    if let Some(m) = resp.matched_asset.as_ref() {
        if !m.filename.trim().is_empty() && !m.download_url.trim().is_empty() {
            return Some(m);
        }
    }
    resp.assets
        .iter()
        .find(|a| a.filename.eq_ignore_ascii_case("lumenhid.exe"))
        .or_else(|| {
            resp.assets.iter().find(|a| {
                let lower = a.filename.to_ascii_lowercase();
                lower.ends_with(".exe") && !lower.contains("setup") && !lower.contains("installer")
            })
        })
        .or_else(|| {
            resp.assets
                .iter()
                .find(|a| a.filename.to_ascii_lowercase().ends_with(".exe"))
        })
}

pub fn parse_relayhub_update_response(
    resp: &RelayHubUpdateResponse,
    current_version: &str,
    base_url: &str,
    repo: &str,
    has_token: bool,
) -> UpdateCheckResult {
    let portal_url = Some(base_url.trim_end_matches('/').to_string());
    let server_status = resp.status.trim().to_ascii_lowercase();

    match server_status.as_str() {
        "auth_required" => {
            return UpdateCheckResult {
                current_version: current_version.to_string(),
                latest_version: None,
                tag_name: None,
                has_update: false,
                provider: "relayhub".to_string(),
                status: "auth_required".to_string(),
                repo: repo.to_string(),
                has_token,
                release_title: None,
                release_notes: None,
                release_url: portal_url,
                published_at: None,
                asset_name: None,
                asset_size: None,
                download_url: None,
                api_asset_url: None,
                checksum_url: None,
                checksum_api_url: None,
                expected_sha256: None,
                auth_required: true,
                detail: if resp.error.trim().is_empty() {
                    "更新源需要鉴权访问（401/403）".to_string()
                } else {
                    resp.error.clone()
                },
            };
        }
        "no_release" => {
            return UpdateCheckResult {
                current_version: current_version.to_string(),
                latest_version: None,
                tag_name: None,
                has_update: false,
                provider: "relayhub".to_string(),
                status: "no_release".to_string(),
                repo: repo.to_string(),
                has_token,
                release_title: None,
                release_notes: None,
                release_url: portal_url,
                published_at: None,
                asset_name: None,
                asset_size: None,
                download_url: None,
                api_asset_url: None,
                checksum_url: None,
                checksum_api_url: None,
                expected_sha256: None,
                auth_required: false,
                detail: "当前频道暂无已发布的正式版本".to_string(),
            };
        }
        "error" => {
            return UpdateCheckResult {
                current_version: current_version.to_string(),
                latest_version: None,
                tag_name: None,
                has_update: false,
                provider: "relayhub".to_string(),
                status: "error".to_string(),
                repo: repo.to_string(),
                has_token,
                release_title: None,
                release_notes: None,
                release_url: portal_url,
                published_at: None,
                asset_name: None,
                asset_size: None,
                download_url: None,
                api_asset_url: None,
                checksum_url: None,
                checksum_api_url: None,
                expected_sha256: None,
                auth_required: false,
                detail: if resp.error.trim().is_empty() {
                    "检查更新失败".to_string()
                } else {
                    resp.error.clone()
                },
            };
        }
        _ => {}
    }

    let latest_clean = resp
        .latest_version
        .trim()
        .trim_start_matches(['v', 'V'])
        .to_string();
    let tag_name = if !resp.tag_name.trim().is_empty() {
        resp.tag_name.trim().to_string()
    } else if !latest_clean.is_empty() {
        format!("v{latest_clean}")
    } else {
        String::new()
    };

    let has_update = !latest_clean.is_empty()
        && server_status != "up_to_date"
        && is_newer_version(current_version, &latest_clean);

    if !has_update {
        return UpdateCheckResult {
            current_version: current_version.to_string(),
            latest_version: (!latest_clean.is_empty()).then_some(latest_clean.clone()),
            tag_name: (!tag_name.is_empty()).then_some(tag_name.clone()),
            has_update: false,
            provider: "relayhub".to_string(),
            status: if latest_clean.is_empty() {
                "error".to_string()
            } else {
                "up_to_date".to_string()
            },
            repo: repo.to_string(),
            has_token,
            release_title: None,
            release_notes: None,
            release_url: portal_url,
            published_at: (!resp.published_at.trim().is_empty()).then_some(resp.published_at.clone()),
            asset_name: None,
            asset_size: None,
            download_url: None,
            api_asset_url: None,
            checksum_url: None,
            checksum_api_url: None,
            expected_sha256: None,
            auth_required: false,
            detail: if latest_clean.is_empty() {
                "更新服务未返回有效版本号".to_string()
            } else {
                format!("当前已是最新版本 v{current_version}（远端最新 v{latest_clean}）")
            },
        };
    }

    let asset = select_relayhub_asset(resp);
    let sha_url = (!resp.sha256sums_url.trim().is_empty()).then_some(resp.sha256sums_url.clone());
    let detail = if let Some(a) = asset {
        format!(
            "发现新版本 v{latest_clean}（{}，{:.1} MB），点击即可安全校验并自动升级",
            a.filename,
            a.size_bytes as f64 / (1024.0 * 1024.0)
        )
    } else {
        format!("发现新版本 v{latest_clean}，但暂未匹配到 Windows 便携版 .exe 安装包")
    };

    UpdateCheckResult {
        current_version: current_version.to_string(),
        latest_version: Some(latest_clean),
        tag_name: (!tag_name.is_empty()).then_some(tag_name),
        has_update: true,
        provider: "relayhub".to_string(),
        status: "update_available".to_string(),
        repo: repo.to_string(),
        has_token,
        release_title: (!resp.title.trim().is_empty()).then_some(resp.title.clone()),
        release_notes: (!resp.release_notes.trim().is_empty()).then_some(resp.release_notes.clone()),
        release_url: portal_url,
        published_at: (!resp.published_at.trim().is_empty()).then_some(resp.published_at.clone()),
        asset_name: asset.map(|a| a.filename.clone()),
        asset_size: asset.map(|a| a.size_bytes),
        download_url: asset.map(|a| a.download_url.clone()),
        api_asset_url: None,
        checksum_url: sha_url,
        checksum_api_url: None,
        expected_sha256: asset
            .map(|a| a.sha256.trim().to_ascii_lowercase())
            .filter(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit())),
        auth_required: false,
        detail,
    }
}

async fn check_for_update_relayhub(
    cfg: &EffectiveUpdaterConfig,
) -> Result<UpdateCheckResult, String> {
    let base = cfg.relayhub_base_url.trim_end_matches('/');
    let url = format!(
        "{base}/api/v1/updates/{}/latest?current_version={CURRENT_APP_VERSION}&channel={}&platform=windows&arch=amd64&install_mode=portable",
        cfg.relayhub_app_slug, cfg.relayhub_channel
    );
    if !is_allowed_relayhub_url(&url) {
        return Err("RelayHub 更新地址未通过 HTTPS 域名白名单校验".to_string());
    }

    let client = build_http_client(Duration::from_secs(25))?;
    let resp = send_get_with_retry(
        || client.get(&url).header("Accept", "application/json"),
        "请求 RelayHub 更新检查失败",
    )
    .await?;

    let status = resp.status();
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Ok(UpdateCheckResult {
            current_version: CURRENT_APP_VERSION.to_string(),
            latest_version: None,
            tag_name: None,
            has_update: false,
            provider: "relayhub".to_string(),
            status: "auth_required".to_string(),
            repo: cfg.repo.clone(),
            has_token: cfg.github_token.is_some(),
            release_title: None,
            release_notes: None,
            release_url: Some(base.to_string()),
            published_at: None,
            asset_name: None,
            asset_size: None,
            download_url: None,
            api_asset_url: None,
            checksum_url: None,
            checksum_api_url: None,
            expected_sha256: None,
            auth_required: true,
            detail: format!("更新源需要鉴权访问（HTTP {status}）"),
        });
    }
    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(UpdateCheckResult {
            current_version: CURRENT_APP_VERSION.to_string(),
            latest_version: None,
            tag_name: None,
            has_update: false,
            provider: "relayhub".to_string(),
            status: "no_release".to_string(),
            repo: cfg.repo.clone(),
            has_token: cfg.github_token.is_some(),
            release_title: None,
            release_notes: None,
            release_url: Some(base.to_string()),
            published_at: None,
            asset_name: None,
            asset_size: None,
            download_url: None,
            api_asset_url: None,
            checksum_url: None,
            checksum_api_url: None,
            expected_sha256: None,
            auth_required: false,
            detail: "RelayHub 尚未登记或发布该应用的正式版本".to_string(),
        });
    }
    if !status.is_success() {
        return Err(format!("RelayHub 更新服务返回异常状态（HTTP {status}）"));
    }

    let parsed = resp
        .json::<RelayHubUpdateResponse>()
        .await
        .map_err(|e| format!("解析 RelayHub 更新响应失败: {}", format_error_chain(&e)))?;

    Ok(parse_relayhub_update_response(
        &parsed,
        CURRENT_APP_VERSION,
        base,
        &cfg.repo,
        cfg.github_token.is_some(),
    ))
}

pub async fn check_for_update(data_dir: &Path) -> Result<UpdateCheckResult, String> {
    let cfg = load_effective_config_full(data_dir);
    if cfg.provider == "github" {
        return check_for_update_github(&cfg.repo, cfg.github_token).await;
    }
    check_for_update_relayhub(&cfg).await
}

/// Preserved GitHub Releases update checker (hidden from frontend UI by default).
pub async fn check_for_update_github(
    repo: &str,
    token: Option<String>,
) -> Result<UpdateCheckResult, String> {
    let repo = validate_repo_slug(repo)?;
    let client = build_http_client(Duration::from_secs(25))?;

    let latest_url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let resp = send_get_with_retry(
        || apply_github_api_headers(client.get(&latest_url), token.as_deref()),
        "请求 GitHub 更新检查失败",
    )
    .await?;

    let status = resp.status();
    let release_opt: Option<GitHubRelease> = if status.is_success() {
        let rel = resp
            .json::<GitHubRelease>()
            .await
            .map_err(|e| format!("解析 GitHub Release JSON 失败: {}", format_error_chain(&e)))?;
        if rel.draft {
            None
        } else {
            Some(rel)
        }
    } else if status == reqwest::StatusCode::NOT_FOUND {
        let list_url = format!("https://api.github.com/repos/{repo}/releases?per_page=5");
        let list_resp = send_get_with_retry(
            || apply_github_api_headers(client.get(&list_url), token.as_deref()),
            "回退查询 GitHub Releases 列表失败",
        )
        .await?;
        let list_status = list_resp.status();
        if list_status.is_success() {
            let list = list_resp
                .json::<Vec<GitHubRelease>>()
                .await
                .map_err(|e| format!("解析 Releases 列表失败: {}", format_error_chain(&e)))?;
            list.into_iter().find(|r| !r.draft)
        } else if list_status == reqwest::StatusCode::UNAUTHORIZED
            || list_status == reqwest::StatusCode::FORBIDDEN
            || (list_status == reqwest::StatusCode::NOT_FOUND && token.is_none())
        {
            return Ok(UpdateCheckResult {
                current_version: CURRENT_APP_VERSION.to_string(),
                latest_version: None,
                tag_name: None,
                has_update: false,
                provider: "github".to_string(),
                status: "auth_required".to_string(),
                repo,
                has_token: token.is_some(),
                release_title: None,
                release_notes: None,
                release_url: None,
                published_at: None,
                asset_name: None,
                asset_size: None,
                download_url: None,
                api_asset_url: None,
                checksum_url: None,
                checksum_api_url: None,
                expected_sha256: None,
                auth_required: true,
                detail: "未检测到公开 Release；若仓库为私有，请在更新设置中填入 GitHub Token，或先推送 v* 标签发布 Release"
                    .to_string(),
            });
        } else {
            return Err(format!("GitHub Releases 接口返回 HTTP {list_status}"));
        }
    } else if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN
    {
        return Ok(UpdateCheckResult {
            current_version: CURRENT_APP_VERSION.to_string(),
            latest_version: None,
            tag_name: None,
            has_update: false,
            provider: "github".to_string(),
            status: "auth_required".to_string(),
            repo,
            has_token: token.is_some(),
            release_title: None,
            release_notes: None,
            release_url: None,
            published_at: None,
            asset_name: None,
            asset_size: None,
            download_url: None,
            api_asset_url: None,
            checksum_url: None,
            checksum_api_url: None,
            expected_sha256: None,
            auth_required: true,
            detail: "GitHub 接口拒绝访问或需要鉴权（401/403），请在更新设置中配置有效的 GitHub Token"
                .to_string(),
        });
    } else {
        return Err(format!("GitHub Release 查询失败，HTTP {status}"));
    };

    let Some(release) = release_opt else {
        return Ok(UpdateCheckResult {
            current_version: CURRENT_APP_VERSION.to_string(),
            latest_version: None,
            tag_name: None,
            has_update: false,
            provider: "github".to_string(),
            status: "no_release".to_string(),
            repo,
            has_token: token.is_some(),
            release_title: None,
            release_notes: None,
            release_url: None,
            published_at: None,
            asset_name: None,
            asset_size: None,
            download_url: None,
            api_asset_url: None,
            checksum_url: None,
            checksum_api_url: None,
            expected_sha256: None,
            auth_required: token.is_none(),
            detail: "仓库暂无已发布的正式 Release（请先在 GitHub 推送 v* 标签或创建 Release）"
                .to_string(),
        });
    };

    let latest_clean = release.tag_name.trim().trim_start_matches(['v', 'V']).to_string();
    let has_update = is_newer_version(CURRENT_APP_VERSION, &release.tag_name);
    let (exe_asset, sha_asset) = select_release_assets(&release.assets);

    let detail = if !has_update {
        format!("当前已是最新版本 v{CURRENT_APP_VERSION}（远端最新 {}）", release.tag_name)
    } else if let Some(exe) = exe_asset {
        format!(
            "发现新版本 {}（{}，{:.1} MB），点击即可拉取并自动升级",
            release.tag_name,
            exe.name,
            exe.size as f64 / (1024.0 * 1024.0)
        )
    } else {
        format!(
            "发现新版本 {}，但 Release 中暂未附带 .exe 安装包（可能 CI 仍在构建中）",
            release.tag_name
        )
    };

    Ok(UpdateCheckResult {
        current_version: CURRENT_APP_VERSION.to_string(),
        latest_version: Some(latest_clean),
        tag_name: Some(release.tag_name),
        has_update,
        provider: "github".to_string(),
        status: if has_update {
            "update_available".to_string()
        } else {
            "up_to_date".to_string()
        },
        repo,
        has_token: token.is_some(),
        release_title: release.name,
        release_notes: release.body,
        release_url: Some(release.html_url),
        published_at: release.published_at,
        asset_name: exe_asset.map(|a| a.name.clone()),
        asset_size: exe_asset.map(|a| a.size),
        download_url: exe_asset.map(|a| a.browser_download_url.clone()),
        api_asset_url: exe_asset.map(|a| a.url.clone()),
        checksum_url: sha_asset.map(|a| a.browser_download_url.clone()),
        checksum_api_url: sha_asset.map(|a| a.url.clone()),
        expected_sha256: None,
        auth_required: false,
        detail,
    })
}

fn sanitize_version_for_filename(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "latest".to_string()
    } else {
        cleaned
    }
}

fn emit_progress(cb: &Option<ProgressCallback>, progress: UpdateProgress) {
    if let Some(f) = cb {
        f(progress);
    }
}

fn escape_ps_single_quoted(raw: &str) -> String {
    raw.replace('\'', "''")
}

/// Builds the detached Windows PowerShell swapper script that waits for `old_pid`, backs up
/// `target_exe` to `.bak`, replaces it with `staged_exe`, rolls back on failure, and relaunches.
pub fn build_windows_swap_script(old_pid: u32, target_exe: &Path, staged_exe: &Path) -> String {
    let target = escape_ps_single_quoted(&target_exe.to_string_lossy());
    let staged = escape_ps_single_quoted(&staged_exe.to_string_lossy());
    let work_dir = target_exe
        .parent()
        .map(|p| escape_ps_single_quoted(&p.to_string_lossy()))
        .unwrap_or_else(|| ".".to_string());

    format!(
        r#"$ErrorActionPreference = 'Stop'
$OldPid = {old_pid}
$TargetExe = '{target}'
$StagedExe = '{staged}'
$BackupExe = '{target}.bak'
$WorkDir = '{work_dir}'

for ($i = 0; $i -lt 40; $i++) {{
    $proc = Get-Process -Id $OldPid -ErrorAction SilentlyContinue
    if (-not $proc) {{ break }}
    Start-Sleep -Milliseconds 500
}}

if (Test-Path -LiteralPath $TargetExe) {{
    Copy-Item -LiteralPath $TargetExe -Destination $BackupExe -Force
}}

$replaced = $false
for ($attempt = 0; $attempt -lt 15; $attempt++) {{
    try {{
        Copy-Item -LiteralPath $StagedExe -Destination $TargetExe -Force
        $replaced = $true
        break
    }} catch {{
        Start-Sleep -Milliseconds 500
    }}
}}

if (-not $replaced) {{
    if (Test-Path -LiteralPath $BackupExe) {{
        try {{ Copy-Item -LiteralPath $BackupExe -Destination $TargetExe -Force }} catch {{}}
    }}
    exit 1
}}

try {{ Remove-Item -LiteralPath $StagedExe -Force -ErrorAction SilentlyContinue }} catch {{}}
Start-Process -FilePath $TargetExe -WorkingDirectory $WorkDir
try {{ Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue }} catch {{}}
"#
    )
}

async fn download_text_asset(
    client: &reqwest::Client,
    token: Option<&str>,
    api_url: Option<&str>,
    browser_url: &str,
) -> Result<String, String> {
    let resp = send_get_with_retry(
        || match (token, api_url) {
            (Some(t), Some(api)) => client
                .get(api)
                .bearer_auth(t)
                .header("Accept", "application/octet-stream")
                .header("X-GitHub-Api-Version", "2022-11-28"),
            _ => client.get(browser_url),
        },
        "下载 SHA256SUMS.txt 失败",
    )
    .await?;
    if !resp.status().is_success() {
        return Err(format!(
            "下载 SHA256SUMS.txt 返回 HTTP {}",
            resp.status()
        ));
    }
    resp.text()
        .await
        .map_err(|e| format!("读取 SHA256SUMS.txt 文本失败: {}", format_error_chain(&e)))
}

pub async fn download_and_apply_update(
    data_dir: &Path,
    update: &UpdateCheckResult,
    progress_cb: Option<ProgressCallback>,
) -> Result<UpdateApplyResult, String> {
    if UPDATE_IN_PROGRESS
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err("已有在线更新任务正在执行，请等待当前任务完成".to_string());
    }
    let _busy_guard = UpdateBusyGuard;

    if !update.has_update {
        return Err("当前没有可升级的新版本".to_string());
    }
    let download_url = update
        .download_url
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "该 Release 尚未附带可下载的 Windows EXE 文件".to_string())?;
    let asset_name = update
        .asset_name
        .as_deref()
        .unwrap_or("LumenHID.exe")
        .to_string();
    let version_tag = sanitize_version_for_filename(
        update
            .latest_version
            .as_deref()
            .or(update.tag_name.as_deref())
            .unwrap_or("latest"),
    );

    let is_github = update.provider.eq_ignore_ascii_case("github");
    let cfg = load_effective_config_full(data_dir);
    let token = if is_github {
        cfg.github_token.clone()
    } else {
        None
    };

    if !is_github {
        if !is_allowed_relayhub_url(download_url) {
            return Err("安全护栏拦截：下载地址不在受信任的 RelayHub 域名白名单内".to_string());
        }
        let Some(sums_url) = update
            .checksum_url
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        else {
            return Err("安全护栏拦截：缺少 SHA256SUMS.txt 校验清单地址（Fail-Closed 中止）".to_string());
        };
        if !is_allowed_relayhub_url(sums_url) {
            return Err("安全护栏拦截：校验清单地址不在受信任的 RelayHub 域名白名单内".to_string());
        }
    }

    let client = build_http_client(Duration::from_secs(300))?;

    // For RelayHub, verify SHA256SUMS.txt before downloading payload (Fail-Closed).
    let relayhub_expected_sha: Option<String> = if !is_github {
        let sums_url = update.checksum_url.as_deref().unwrap();
        let sums_text = download_text_asset(&client, None, None, sums_url).await?;
        let expected = parse_sha256_for_asset(&sums_text, &asset_name).ok_or_else(|| {
            format!("SHA256SUMS.txt 中缺少 {asset_name} 的校验值（Fail-Closed 中止）")
        })?;
        if let Some(meta_sha) = update.expected_sha256.as_deref() {
            if !meta_sha.eq_ignore_ascii_case(&expected) {
                return Err("发布元数据 SHA256 与 SHA256SUMS.txt 不一致（Fail-Closed 中止）".to_string());
            }
        }
        Some(expected)
    } else {
        None
    };

    let updates_dir = data_dir.join("updates");
    fs::create_dir_all(&updates_dir).map_err(|e| format!("创建更新暂存目录失败: {e}"))?;
    let part_path = updates_dir.join(format!("LumenHID-{version_tag}.exe.part"));
    let staged_path = updates_dir.join(format!("LumenHID-{version_tag}.exe"));
    if part_path.exists() {
        let _ = fs::remove_file(&part_path);
    }

    let source_label = if is_github { "GitHub" } else { "RelayHub" };
    emit_progress(
        &progress_cb,
        UpdateProgress {
            stage: "downloading".to_string(),
            downloaded_bytes: 0,
            total_bytes: update.asset_size,
            percent: 0,
            message: format!("正在从 {source_label} 拉取 {asset_name}..."),
        },
    );

    let req = if is_github {
        match (token.as_deref(), update.api_asset_url.as_deref()) {
            (Some(t), Some(api)) => client
                .get(api)
                .bearer_auth(t)
                .header("Accept", "application/octet-stream")
                .header("X-GitHub-Api-Version", "2022-11-28"),
            _ => client.get(download_url),
        }
    } else {
        client.get(download_url)
    };

    let mut resp = req
        .send()
        .await
        .map_err(|e| format!("连接 {source_label} 下载资产失败: {}", format_error_chain(&e)))?;
    if !resp.status().is_success() {
        return Err(format!("下载新版本返回 HTTP {}", resp.status()));
    }

    let total_bytes = resp.content_length().or(update.asset_size);
    if total_bytes.is_some_and(|t| t > MAX_INSTALLER_BYTES) {
        return Err("更新包体积超过安全上限（500 MB），已中止升级".to_string());
    }
    let mut part_file =
        fs::File::create(&part_path).map_err(|e| format!("创建下载缓存文件失败: {e}"))?;

    let mut downloaded: u64 = 0;
    let mut last_reported_bytes: u64 = 0;
    let mut last_reported_pct: u8 = 0;

    loop {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                downloaded = downloaded.saturating_add(chunk.len() as u64);
                if downloaded > MAX_INSTALLER_BYTES {
                    drop(part_file);
                    let _ = fs::remove_file(&part_path);
                    return Err("更新包下载体积超过安全上限（500 MB），已中止升级".to_string());
                }
                part_file
                    .write_all(&chunk)
                    .map_err(|e| format!("写入更新包缓存失败: {e}"))?;

                let pct = match total_bytes {
                    Some(total) if total > 0 => ((downloaded.saturating_mul(100)) / total).min(99) as u8,
                    _ => 0,
                };
                if pct >= last_reported_pct.saturating_add(2)
                    || downloaded.saturating_sub(last_reported_bytes) >= 262_144
                {
                    last_reported_pct = pct;
                    last_reported_bytes = downloaded;
                    emit_progress(
                        &progress_cb,
                        UpdateProgress {
                            stage: "downloading".to_string(),
                            downloaded_bytes: downloaded,
                            total_bytes,
                            percent: pct,
                            message: format!(
                                "正在下载 {asset_name}（{:.1} MB）...",
                                downloaded as f64 / (1024.0 * 1024.0)
                            ),
                        },
                    );
                }
            }
            Ok(None) => break,
            Err(e) => {
                drop(part_file);
                let _ = fs::remove_file(&part_path);
                return Err(format!("下载流中断: {e}"));
            }
        }
    }
    part_file
        .flush()
        .map_err(|e| format!("刷新更新包写入缓冲失败: {e}"))?;
    drop(part_file);

    emit_progress(
        &progress_cb,
        UpdateProgress {
            stage: "verifying".to_string(),
            downloaded_bytes: downloaded,
            total_bytes,
            percent: 100,
            message: "下载完成，正在校验 PE 文件头与 SHA256 指纹...".to_string(),
        },
    );

    let meta = fs::metadata(&part_path).map_err(|e| format!("读取已下载文件失败: {e}"))?;
    if meta.len() < 1_000_000 {
        let _ = fs::remove_file(&part_path);
        return Err(format!(
            "下载产物大小异常（{} 字节，低于 1MB 安全下限），已中止升级",
            meta.len()
        ));
    }

    {
        let mut f = fs::File::open(&part_path).map_err(|e| format!("校验 PE 头失败: {e}"))?;
        let mut magic = [0u8; 2];
        f.read_exact(&mut magic)
            .map_err(|e| format!("读取 PE 魔数失败: {e}"))?;
        if &magic != b"MZ" {
            let _ = fs::remove_file(&part_path);
            return Err("安全护栏拦截：下载产物不是有效的 Windows PE 可执行文件（缺少 MZ 头）".to_string());
        }
    }

    if let Some(expected_hash) = relayhub_expected_sha {
        let actual_hash = compute_sha256_hex(&part_path)?;
        if actual_hash != expected_hash {
            let _ = fs::remove_file(&part_path);
            return Err(format!(
                "SHA256 校验不匹配！预期 {expected_hash}，实际 {actual_hash}，已删除损坏安装包"
            ));
        }
    } else if let Some(checksum_browser_url) = update.checksum_url.as_deref() {
        let sums_text = download_text_asset(
            &client,
            token.as_deref(),
            update.checksum_api_url.as_deref(),
            checksum_browser_url,
        )
        .await?;
        if let Some(expected_hash) = parse_sha256_for_asset(&sums_text, &asset_name) {
            let actual_hash = compute_sha256_hex(&part_path)?;
            if actual_hash != expected_hash {
                let _ = fs::remove_file(&part_path);
                return Err(format!(
                    "SHA256 校验不匹配！预期 {expected_hash}，实际 {actual_hash}，已删除损坏安装包"
                ));
            }
        }
    }

    if staged_path.exists() {
        let _ = fs::remove_file(&staged_path);
    }
    fs::rename(&part_path, &staged_path).map_err(|e| {
        let _ = fs::remove_file(&part_path);
        format!("移动暂存安装包失败: {e}")
    })?;

    let current_exe = std::env::current_exe().map_err(|e| format!("定位当前程序路径失败: {e}"))?;
    let exe_lower = current_exe.to_string_lossy().to_ascii_lowercase();
    if exe_lower.contains("\\target\\debug\\") || exe_lower.contains("\\target\\release\\") {
        let staged_str = staged_path.to_string_lossy().to_string();
        emit_progress(
            &progress_cb,
            UpdateProgress {
                stage: "ready_dev".to_string(),
                downloaded_bytes: downloaded,
                total_bytes,
                percent: 100,
                message: format!("开发模式校验完成，新版已缓存至 {staged_str}"),
            },
        );
        return Ok(UpdateApplyResult {
            will_restart: false,
            staged_path: staged_str.clone(),
            detail: format!(
                "开发模式下已完成下载与 SHA256 校验，新版本保存在 {staged_str}（便携版 EXE 运行时将自动替换并重启）"
            ),
        });
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        emit_progress(
            &progress_cb,
            UpdateProgress {
                stage: "applying".to_string(),
                downloaded_bytes: downloaded,
                total_bytes,
                percent: 100,
                message: "正在创建原程序 .bak 备份并准备自动替换重启...".to_string(),
            },
        );

        let script_path = updates_dir.join("apply_update.ps1");
        let script_body =
            build_windows_swap_script(std::process::id(), &current_exe, &staged_path);
        let mut bom_bytes = vec![0xEF, 0xBB, 0xBF];
        bom_bytes.extend_from_slice(script_body.as_bytes());
        fs::write(&script_path, bom_bytes)
            .map_err(|e| format!("写入自动更新替换脚本失败: {e}"))?;

        crate::keyboard_engine::shutdown();

        std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-WindowStyle",
                "Hidden",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
            ])
            .arg(&script_path)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("拉起后台替换进程失败: {e}"))?;

        let staged_str = staged_path.to_string_lossy().to_string();
        Ok(UpdateApplyResult {
            will_restart: true,
            staged_path: staged_str,
            detail: "新版本校验通过，正在自动备份旧版并重启 LumenHID...".to_string(),
        })
    }

    #[cfg(not(windows))]
    {
        let staged_str = staged_path.to_string_lossy().to_string();
        Ok(UpdateApplyResult {
            will_restart: false,
            staged_path: staged_str.clone(),
            detail: format!("非 Windows 平台已完成下载校验，新版路径: {staged_str}"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_compares_semver_versions() {
        assert_eq!(parse_semver("1.0.0"), Some(((1, 0, 0), None)));
        assert_eq!(parse_semver("v1.2.3"), Some(((1, 2, 3), None)));
        assert_eq!(parse_semver("V2.4"), Some(((2, 4, 0), None)));
        assert_eq!(
            parse_semver("v1.0.0-beta.1+build5"),
            Some(((1, 0, 0), Some("beta.1".to_string())))
        );
        assert_eq!(parse_semver("invalid"), None);

        assert!(is_newer_version("1.0.0", "v1.0.1"));
        assert!(is_newer_version("1.0.0", "v1.1.0"));
        assert!(is_newer_version("1.0.0", "2.0.0"));
        assert!(is_newer_version("1.0.0-beta.1", "v1.0.0"));
        assert!(!is_newer_version("1.0.0", "v1.0.0"));
        assert!(!is_newer_version("1.2.0", "v1.1.9"));
        assert!(!is_newer_version("1.0.0", "v1.0.0-rc.1"));
    }

    #[test]
    fn parses_sha256sums_with_bom_crlf_and_binary_prefix() {
        let sample = "\u{feff}e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  *LumenHID-Portable-win-x64.zip\r\nA1B2C3D4E5F60718293A4B5C6D7E8F90123456789ABCDEF0123456789ABCDEF0  LumenHID.exe\r\n";
        let got = parse_sha256_for_asset(sample, "lumenhid.exe").unwrap();
        assert_eq!(
            got,
            "a1b2c3d4e5f60718293a4b5c6d7e8f90123456789abcdef0123456789abcdef0"
        );

        let bad_hash = "1234  LumenHID.exe\n";
        assert!(parse_sha256_for_asset(bad_hash, "LumenHID.exe").is_none());
    }

    #[test]
    fn selects_portable_exe_and_sha256_from_ci_assets() {
        let assets = vec![
            GitHubReleaseAsset {
                name: "LumenHID-Portable-win-x64.zip".to_string(),
                url: "https://api.github.com/repos/NGLS-ls/LumenHID/releases/assets/1".to_string(),
                browser_download_url: "https://github.com/1".to_string(),
                size: 12_000_000,
            },
            GitHubReleaseAsset {
                name: "LumenHID.exe".to_string(),
                url: "https://api.github.com/repos/NGLS-ls/LumenHID/releases/assets/2".to_string(),
                browser_download_url: "https://github.com/2".to_string(),
                size: 14_000_000,
            },
            GitHubReleaseAsset {
                name: "SHA256SUMS.txt".to_string(),
                url: "https://api.github.com/repos/NGLS-ls/LumenHID/releases/assets/3".to_string(),
                browser_download_url: "https://github.com/3".to_string(),
                size: 128,
            },
        ];

        let (exe, sha) = select_release_assets(&assets);
        assert_eq!(exe.unwrap().name, "LumenHID.exe");
        assert_eq!(sha.unwrap().name, "SHA256SUMS.txt");
    }

    #[test]
    fn validates_github_repo_slug_strictly() {
        assert_eq!(
            validate_repo_slug(" NGLS-ls/LumenHID/ ").unwrap(),
            "NGLS-ls/LumenHID"
        );
        assert!(validate_repo_slug("https://github.com/NGLS-ls/LumenHID").is_err());
        assert!(validate_repo_slug("NGLS-ls/../LumenHID").is_err());
        assert!(validate_repo_slug("LumenHID").is_err());
        assert!(validate_repo_slug("owner/repo with space").is_err());
    }

    #[test]
    fn builds_swap_script_with_escaped_paths_and_backup_rollback() {
        let script = build_windows_swap_script(
            4242,
            Path::new(r"D:\dev\O'Reilly 测试\LumenHID.exe"),
            Path::new(r"D:\dev\O'Reilly 测试\LumenHID.data\updates\LumenHID-1.1.0.exe"),
        );
        assert!(script.contains("$OldPid = 4242"));
        assert!(script.contains(r"D:\dev\O''Reilly 测试\LumenHID.exe"));
        assert!(script.contains("$BackupExe = "));
        assert!(script.contains("Copy-Item -LiteralPath $BackupExe -Destination $TargetExe -Force"));
        assert!(script.contains("Start-Process -FilePath $TargetExe -WorkingDirectory $WorkDir"));
    }

    #[test]
    fn saves_and_masks_updater_settings_without_leaking_token() {
        let tmp = std::env::temp_dir().join(format!("lumenhid_updater_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let view = save_updater_settings(
            &tmp,
            "NGLS-ls/LumenHID",
            Some("ghp_secret_example_token".to_string()),
            false,
        )
        .unwrap();
        assert_eq!(view.repo, "NGLS-ls/LumenHID");
        assert!(view.has_token);

        let cleared = save_updater_settings(&tmp, "NGLS-ls/LumenHID", None, true).unwrap();
        assert_eq!(cleared.repo, "NGLS-ls/LumenHID");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn enforces_relayhub_https_domain_allowlist() {
        assert!(is_allowed_relayhub_url(
            "https://sz.nglsls.site/ae/dashbord/api/v1/updates/lumenhid/latest"
        ));
        assert!(!is_allowed_relayhub_url(
            "http://sz.nglsls.site/ae/dashbord/api/v1/updates/lumenhid/latest"
        ));
        assert!(!is_allowed_relayhub_url(
            "https://user:pass@sz.nglsls.site/ae/dashbord/dl/a.exe"
        ));
        assert!(!is_allowed_relayhub_url(
            "https://sz.nglsls.site.evil.com/ae/dashbord/dl/a.exe"
        ));
        assert!(!is_allowed_relayhub_url("https://github.com/a/b.exe"));

        assert!(is_allowed_external_link("https://sz.nglsls.site/ae/dashbord"));
        assert!(is_allowed_external_link("https://github.com/NGLS-ls/LumenHID/releases"));
        assert!(!is_allowed_external_link("https://evil.com/x"));
    }

    #[test]
    fn parses_relayhub_update_statuses_explicitly() {
        let base = "https://sz.nglsls.site/ae/dashbord";
        let sha = "a".repeat(64);

        let avail = RelayHubUpdateResponse {
            status: "update_available".to_string(),
            has_update: true,
            channel: "stable".to_string(),
            latest_version: "2.0.0".to_string(),
            tag_name: "v2.0.0".to_string(),
            title: "LumenHID v2.0.0".to_string(),
            release_notes: "notes".to_string(),
            published_at: "2026-12-20T00:00:00Z".to_string(),
            sha256sums_url: format!("{base}/api/v1/updates/lumenhid/2.0.0/SHA256SUMS.txt"),
            matched_asset: Some(RelayHubAsset {
                filename: "LumenHID.exe".to_string(),
                size_bytes: 12_345_678,
                sha256: sha.clone(),
                platform: "windows".to_string(),
                arch: "amd64".to_string(),
                install_mode: "portable".to_string(),
                download_url: format!("{base}/dl/apps/lumenhid/2.0.0/LumenHID.exe"),
            }),
            assets: vec![],
            error: String::new(),
        };
        let r = parse_relayhub_update_response(&avail, "1.4.4", base, DEFAULT_GITHUB_REPO, false);
        assert_eq!(r.provider, "relayhub");
        assert_eq!(r.status, "update_available");
        assert!(r.has_update);
        assert_eq!(r.expected_sha256.as_deref(), Some(sha.as_str()));

        for (st, expected_auth) in [
            ("auth_required", true),
            ("no_release", false),
            ("error", false),
        ] {
            let resp = RelayHubUpdateResponse {
                status: st.to_string(),
                has_update: false,
                channel: "stable".to_string(),
                latest_version: String::new(),
                tag_name: String::new(),
                title: String::new(),
                release_notes: String::new(),
                published_at: String::new(),
                sha256sums_url: String::new(),
                matched_asset: None,
                assets: vec![],
                error: "err".to_string(),
            };
            let parsed = parse_relayhub_update_response(&resp, "1.4.4", base, DEFAULT_GITHUB_REPO, false);
            assert_eq!(parsed.status, st);
            assert!(!parsed.has_update);
            assert_eq!(parsed.auth_required, expected_auth);
        }

        let tmp = std::env::temp_dir().join(format!("lumenhid_provider_default_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let st = get_updater_settings(&tmp);
        assert_eq!(st.provider, "relayhub");
        assert_eq!(st.relayhub_base_url, DEFAULT_RELAYHUB_BASE_URL);
        assert_eq!(st.relayhub_app_slug, DEFAULT_RELAYHUB_APP_SLUG);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn formats_nested_error_chain() {
        let io_err = std::io::Error::new(std::io::ErrorKind::TimedOut, "connect timed out");
        assert_eq!(format_error_chain(&io_err), "connect timed out");
    }

    #[test]
    #[ignore = "Read-only live GitHub Releases check"]
    fn live_readonly_github_update_check() {
        let tmp = std::env::temp_dir().join(format!("lumenhid_live_update_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let rt = tokio::runtime::Runtime::new().unwrap();
        let res = rt.block_on(check_for_update(&tmp));
        let _ = fs::remove_dir_all(&tmp);

        let info = res.expect("GitHub Releases live check failed");
        println!("Live GitHub check: {:?}", info);
        assert!(!info.auth_required, "Public repo should not require auth");
        assert!(info.tag_name.is_some(), "Expected at least one published tag");
    }
}
