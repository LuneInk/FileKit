use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};
use filekit_core::DesktopError;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha512};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;
use url::Url;
use uuid::Uuid;

pub const GITHUB_REPO: &str = "LuneInk/file-toolbox";
pub const GITHUB_RELEASES: &str = "https://github.com/LuneInk/file-toolbox/releases";
pub const GITHUB_LATEST_RELEASE: &str = "https://github.com/LuneInk/file-toolbox/releases/latest";
// Only installations with this marker can use the Tauri update channel.
pub const NSIS_INSTALL_MARKER: &str = ".file-toolbox-tauri-installed";
const TAURI_MANIFEST: &str = "latest-tauri.yml";
pub const UPDATE_CHECK_TIMEOUT_MS: u64 = 15_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppUpdateState {
    Idle,
    Checking,
    Available,
    Downloading,
    Downloaded,
    Installing,
    UpToDate,
    Unsupported,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppPackageType {
    Development,
    Installer,
    Portable,
    Archive,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AppUpdateStatus {
    pub state: AppUpdateState,
    pub supported: bool,
    pub package_type: AppPackageType,
    pub portable: bool,
    pub current: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transferred: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes_per_second: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateInstallResponse {
    pub accepted: bool,
    pub status: AppUpdateStatus,
}

#[derive(Debug, Clone)]
pub struct VerifiedDownloadTarget {
    pub file_name: String,
    pub download_url: String,
    pub sha512_hex: String,
    pub expected_size: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct ReleaseMetadata {
    pub version: String,
    pub name: String,
    pub body: String,
    pub url: String,
    pub download: Option<VerifiedDownloadTarget>,
}

// Repository IDs survive owner and repository renames. If the ID endpoint is not
// reachable, a conventional /releases/latest HEAD can still give a manual link.
const LATEST_BY_ID: &str = "https://api.github.com/repositories/1186311225/releases/latest";

#[derive(Deserialize)]
struct PublishedRelease {
    tag_name: String,
    html_url: String,
    name: Option<String>,
    body: Option<String>,
    draft: bool,
    prerelease: bool,
    #[serde(default)]
    assets: Vec<serde_json::Value>,
}

impl PublishedRelease {
    fn into_metadata(self) -> Option<(ReleaseMetadata, Vec<serde_json::Value>)> {
        if self.draft || self.prerelease {
            return None;
        }
        let version = normalize_version_tag(&self.tag_name)?;
        if self.tag_name != format!("v{version}") {
            return None;
        }
        let url = Url::parse(&self.html_url).ok()?;
        let parts: Vec<_> = url.path_segments()?.collect();
        if url.origin().ascii_serialization() != "https://github.com"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || parts.len() != 5
            || parts[0].is_empty()
            || parts[1].is_empty()
            || parts[2..] != ["releases", "tag", self.tag_name.as_str()]
        {
            return None;
        }
        let metadata = ReleaseMetadata {
            name: self
                .name
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("FileKit {version}")),
            version,
            body: self.body.unwrap_or_default(),
            url: self.html_url,
            download: None,
        };
        Some((metadata, self.assets))
    }
}

fn asset_redirect_policy() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error("too many redirects");
        }
        if validate_release_download_url(attempt.url().as_str()).is_err() {
            return attempt.error("redirect host not allowed");
        }
        attempt.follow()
    })
}

#[derive(Debug, Clone)]
pub struct DownloadedInstaller {
    pub path: PathBuf,
    pub sha512_hex: String,
}

pub trait UpdateStatusSink: Send + Sync + 'static {
    fn emit(&self, status: AppUpdateStatus);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedLatestYml {
    pub version: String,
    pub path: String,
    pub sha512_hex: String,
    pub size: Option<u64>,
}

pub fn normalize_version_tag(tag_name: &str) -> Option<String> {
    let trimmed = tag_name.trim().trim_start_matches(['v', 'V']).trim();
    if trimmed.is_empty() {
        return None;
    }
    if !trimmed
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '+' | '-'))
    {
        return None;
    }
    Some(trimmed.to_owned())
}

pub fn release_page_url(version: Option<&str>) -> String {
    match version.and_then(normalize_version_tag) {
        Some(normalized) => format!("{GITHUB_RELEASES}/tag/v{normalized}"),
        None => GITHUB_RELEASES.to_owned(),
    }
}

pub fn compare_versions(candidate: &str, current: &str) -> Result<i32, DesktopError> {
    let parse = |value: &str| -> Result<Vec<u64>, DesktopError> {
        let normalized = normalize_version_tag(value).ok_or_else(|| {
            DesktopError::new("INVALID_VERSION", format!("版本号格式异常: {value}"))
        })?;
        let parts: Vec<&str> = normalized.split('.').collect();
        if !(2..=4).contains(&parts.len()) {
            return Err(DesktopError::new(
                "INVALID_VERSION",
                format!("版本号格式异常: {value}"),
            ));
        }
        parts
            .into_iter()
            .map(|part| {
                if part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()) {
                    return Err(DesktopError::new(
                        "INVALID_VERSION",
                        format!("版本号格式异常: {value}"),
                    ));
                }
                part.parse::<u64>().map_err(|_| {
                    DesktopError::new("INVALID_VERSION", format!("版本号格式异常: {value}"))
                })
            })
            .collect()
    };
    let left = parse(candidate)?;
    let right = parse(current)?;
    let len = left.len().max(right.len());
    for i in 0..len {
        let a = *left.get(i).unwrap_or(&0);
        let b = *right.get(i).unwrap_or(&0);
        if a > b {
            return Ok(1);
        }
        if a < b {
            return Ok(-1);
        }
    }
    Ok(0)
}

pub fn latest_release_version_from_url(raw_url: &str) -> Result<String, DesktopError> {
    let parsed = Url::parse(raw_url)
        .map_err(|_| DesktopError::new("UPDATE_CHECK_FAILED", "最新版本地址无效"))?;
    let host = parsed
        .host_str()
        .map(|h| h.to_ascii_lowercase())
        .unwrap_or_default();
    if parsed.scheme() != "https" || (host != "github.com" && host != "www.github.com") {
        return Err(DesktopError::new(
            "UPDATE_CHECK_FAILED",
            "最新版本地址不在允许范围内",
        ));
    }
    let parts: Vec<&str> = parsed
        .path()
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    if parts.len() < 5 {
        return Err(DesktopError::new(
            "UPDATE_CHECK_FAILED",
            "无法从发布地址识别最新版本",
        ));
    }
    let repo = format!("{}/{}", parts[0], parts[1]);
    if !repo.eq_ignore_ascii_case(GITHUB_REPO) || parts[2] != "releases" || parts[3] != "tag" {
        return Err(DesktopError::new(
            "UPDATE_CHECK_FAILED",
            "无法从发布地址识别最新版本",
        ));
    }
    normalize_version_tag(parts[4])
        .ok_or_else(|| DesktopError::new("UPDATE_CHECK_FAILED", "发布页版本号格式异常"))
}

pub fn validate_release_download_url(raw_url: &str) -> Result<String, DesktopError> {
    let parsed = Url::parse(raw_url)
        .map_err(|_| DesktopError::new("UPDATE_DOWNLOAD_FAILED", "更新包下载地址无效"))?;
    if parsed.scheme() != "https"
        || parsed.port().is_some()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(DesktopError::new(
            "UPDATE_DOWNLOAD_FAILED",
            "更新包仅允许通过 HTTPS 下载",
        ));
    }
    let host = parsed
        .host_str()
        .map(|h| h.to_ascii_lowercase())
        .unwrap_or_default();
    let allowed = matches!(
        host.as_str(),
        "github.com"
            | "www.github.com"
            | "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
    );
    if !allowed {
        return Err(DesktopError::new(
            "UPDATE_DOWNLOAD_FAILED",
            "更新包下载地址不在允许的 GitHub 域名范围内",
        ));
    }
    Ok(parsed.to_string())
}

pub fn decode_sha512_to_hex(raw: &str) -> Result<String, DesktopError> {
    let trimmed = raw.trim().trim_matches(['"', '\'']);
    let without_prefix = trimmed.strip_prefix("sha512:").unwrap_or(trimmed);
    if without_prefix.len() == 128 && without_prefix.chars().all(|c| c.is_ascii_hexdigit()) {
        return Ok(without_prefix.to_ascii_lowercase());
    }
    let bytes = BASE64_STANDARD
        .decode(without_prefix)
        .map_err(|_| DesktopError::new("UPDATE_VERIFY_FAILED", "更新校验摘要格式无效"))?;
    if bytes.len() != 64 {
        return Err(DesktopError::new(
            "UPDATE_VERIFY_FAILED",
            "更新校验摘要长度异常",
        ));
    }
    Ok(hex::encode(bytes))
}

pub fn parse_latest_yml(content: &str) -> Result<ParsedLatestYml, DesktopError> {
    let mut version = None;
    let mut path = None;
    let mut sha512 = None;
    let mut size = None;
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(val) = line.strip_prefix("version:") {
            version = normalize_version_tag(val.trim().trim_matches(['"', '\'']));
        } else if let Some(val) = line.strip_prefix("path:") {
            let trimmed = val.trim().trim_matches(['"', '\'']);
            if !trimmed.is_empty() {
                path = Some(trimmed.to_owned());
            }
        } else if let Some(val) = line.strip_prefix("sha512:") {
            let trimmed = val.trim().trim_matches(['"', '\'']);
            if !trimmed.is_empty() {
                sha512 = Some(decode_sha512_to_hex(trimmed)?);
            }
        } else if let Some(val) = line.strip_prefix("size:") {
            if size.is_none() {
                size = val.trim().parse::<u64>().ok();
            }
        }
    }
    let Some(version) = version else {
        return Err(DesktopError::new(
            "UPDATE_VERIFY_FAILED",
            "latest-tauri.yml 缺少版本号",
        ));
    };
    let Some(path) = path else {
        return Err(DesktopError::new(
            "UPDATE_VERIFY_FAILED",
            "latest-tauri.yml 缺少安装包文件名",
        ));
    };
    let Some(sha512_hex) = sha512 else {
        return Err(DesktopError::new(
            "UPDATE_VERIFY_FAILED",
            "latest-tauri.yml 缺少 SHA-512 校验值",
        ));
    };
    Ok(ParsedLatestYml {
        version,
        path,
        sha512_hex,
        size,
    })
}

pub fn detect_package_type(
    is_packaged: bool,
    exe_dir: Option<&Path>,
    portable_env: bool,
) -> AppPackageType {
    if !is_packaged {
        return AppPackageType::Development;
    }
    if portable_env {
        return AppPackageType::Portable;
    }
    if exe_dir.is_some_and(|dir| dir.join(NSIS_INSTALL_MARKER).is_file()) {
        return AppPackageType::Installer;
    }
    AppPackageType::Archive
}

pub fn current_package_type() -> AppPackageType {
    let is_packaged = !cfg!(debug_assertions);
    let portable_env = std::env::var_os("PORTABLE_EXECUTABLE_FILE").is_some()
        || std::env::var_os("PORTABLE_EXECUTABLE_DIR").is_some();
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    detect_package_type(is_packaged, exe_dir.as_deref(), portable_env)
}

pub fn unsupported_message(package_type: AppPackageType) -> &'static str {
    match package_type {
        AppPackageType::Portable => "便携单文件版通过发布页手动更新，避免覆盖正在运行的程序文件。",
        AppPackageType::Archive => "压缩包版通过发布页手动更新，下载后关闭程序并解压替换。",
        AppPackageType::Development => "开发环境不执行真实软件更新，请使用打包后的安装版测试。",
        AppPackageType::Installer => "当前版本不支持软件内更新。",
    }
}

pub fn verify_file_sha512(path: &Path, expected_hex: &str) -> Result<(), DesktopError> {
    let mut file = fs::File::open(path).map_err(|error| {
        DesktopError::new(
            "UPDATE_VERIFY_FAILED",
            format!("无法打开已下载更新包: {error}"),
        )
    })?;
    let mut hasher = Sha512::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(|error| {
            DesktopError::new("UPDATE_VERIFY_FAILED", format!("校验更新包失败: {error}"))
        })?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let actual = hex::encode(hasher.finalize());
    if !actual.eq_ignore_ascii_case(expected_hex) {
        return Err(DesktopError::new(
            "UPDATE_VERIFY_FAILED",
            "更新安装包校验和不一致，已拒绝安装",
        ));
    }
    Ok(())
}

fn default_updates_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("APPDATA"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("FileToolbox").join("updates")
}

struct UpdateInner {
    status: AppUpdateStatus,
    download_target: Option<VerifiedDownloadTarget>,
    downloaded_file: Option<DownloadedInstaller>,
}

pub struct UpdateManager {
    current_version: String,
    package_type: AppPackageType,
    updates_dir: PathBuf,
    sink: Arc<dyn UpdateStatusSink>,
    inner: Mutex<UpdateInner>,
    operation: Mutex<()>,
}

impl UpdateManager {
    pub fn new(
        current_version: impl Into<String>,
        package_type: AppPackageType,
        sink: Arc<dyn UpdateStatusSink>,
    ) -> Self {
        Self::with_updates_dir(current_version, package_type, default_updates_dir(), sink)
    }

    pub fn with_updates_dir(
        current_version: impl Into<String>,
        package_type: AppPackageType,
        updates_dir: PathBuf,
        sink: Arc<dyn UpdateStatusSink>,
    ) -> Self {
        let current = current_version.into();
        let supported = cfg!(windows) && package_type == AppPackageType::Installer;
        Self {
            current_version: current.clone(),
            package_type,
            updates_dir,
            sink,
            inner: Mutex::new(UpdateInner {
                status: AppUpdateStatus {
                    state: AppUpdateState::Idle,
                    supported,
                    package_type,
                    portable: package_type == AppPackageType::Portable,
                    current,
                    error: None,
                    latest: None,
                    name: None,
                    body: None,
                    url: None,
                    percent: None,
                    transferred: None,
                    total: None,
                    bytes_per_second: None,
                },
                download_target: None,
                downloaded_file: None,
            }),
            operation: Mutex::new(()),
        }
    }

    pub fn is_supported(&self) -> bool {
        cfg!(windows) && self.package_type == AppPackageType::Installer
    }

    fn base_status(&self, status: &mut AppUpdateStatus) {
        status.current = self.current_version.clone();
        status.package_type = self.package_type;
        status.portable = self.package_type == AppPackageType::Portable;
        status.supported = self.is_supported();
    }

    async fn publish(&self, mutate: impl FnOnce(&mut AppUpdateStatus)) -> AppUpdateStatus {
        let status = {
            let mut inner = self.inner.lock().await;
            mutate(&mut inner.status);
            self.base_status(&mut inner.status);
            inner.status.clone()
        };
        self.sink.emit(status.clone());
        status
    }

    pub async fn get_status(&self) -> AppUpdateStatus {
        let mut current = self.inner.lock().await.status.clone();
        if current.state == AppUpdateState::Idle && !self.is_supported() {
            current.state = AppUpdateState::Unsupported;
            current.url = Some(GITHUB_RELEASES.to_owned());
            current.error = Some(unsupported_message(self.package_type).to_owned());
        }
        current
    }

    pub async fn unsupported_status(&self) -> AppUpdateStatus {
        let package_type = self.package_type;
        self.publish(|status| {
            status.state = AppUpdateState::Unsupported;
            status.supported = false;
            status.latest = None;
            status.url = Some(GITHUB_RELEASES.to_owned());
            status.error = Some(unsupported_message(package_type).to_owned());
        })
        .await
    }

    pub async fn check(&self) -> AppUpdateStatus {
        let Ok(_guard) = self.operation.try_lock() else {
            return self.inner.lock().await.status.clone();
        };
        {
            let inner = self.inner.lock().await;
            if matches!(
                inner.status.state,
                AppUpdateState::Downloading
                    | AppUpdateState::Downloaded
                    | AppUpdateState::Installing
            ) {
                return inner.status.clone();
            }
        }
        self.publish(|status| {
            status.state = AppUpdateState::Checking;
            status.latest = None;
            status.name = Some(String::new());
            status.body = Some(String::new());
            status.url = Some(GITHUB_RELEASES.to_owned());
            status.error = None;
            status.percent = Some(0.0);
            status.transferred = Some(0);
            status.total = Some(0);
            status.bytes_per_second = Some(0);
        })
        .await;

        match self.fetch_latest_release().await {
            Ok(release) => {
                let cmp = match compare_versions(&release.version, &self.current_version) {
                    Ok(cmp) => cmp,
                    Err(error) => {
                        return self
                            .publish(|status| {
                                status.state = AppUpdateState::Error;
                                status.error = Some(error.message);
                            })
                            .await;
                    }
                };
                if cmp <= 0 {
                    let mut inner = self.inner.lock().await;
                    inner.download_target = None;
                    drop(inner);
                    return self
                        .publish(|status| {
                            status.state = AppUpdateState::UpToDate;
                            status.latest = Some(release.version);
                            status.name = Some(release.name);
                            status.body = Some(release.body);
                            status.url = Some(release.url);
                            status.error = None;
                        })
                        .await;
                }
                let has_verified_target = release.download.is_some();
                {
                    let mut inner = self.inner.lock().await;
                    inner.download_target = release.download;
                }
                let supported = self.is_supported() && has_verified_target;
                let status = {
                    let mut inner = self.inner.lock().await;
                    inner.status.state = AppUpdateState::Available;
                    inner.status.latest = Some(release.version);
                    inner.status.name = Some(release.name);
                    inner.status.body = Some(release.body);
                    inner.status.url = Some(release.url);
                    inner.status.error = None;
                    inner.status.percent = Some(0.0);
                    inner.status.transferred = Some(0);
                    inner.status.total = Some(0);
                    inner.status.bytes_per_second = Some(0);
                    self.base_status(&mut inner.status);
                    inner.status.supported = supported;
                    inner.status.clone()
                };
                self.sink.emit(status.clone());
                status
            }
            Err(error) => {
                self.publish(|status| {
                    status.state = AppUpdateState::Error;
                    status.error = Some(error.message);
                })
                .await
            }
        }
    }

    async fn latest_by_id(
        client: &reqwest::Client,
    ) -> Option<(ReleaseMetadata, Vec<serde_json::Value>)> {
        let response = client
            .get(LATEST_BY_ID)
            .header("Accept", "application/vnd.github+json")
            .send()
            .await
            .ok()?;
        if !response.status().is_success() {
            return None;
        }
        response
            .json::<PublishedRelease>()
            .await
            .ok()?
            .into_metadata()
    }

    async fn fetch_latest_release(&self) -> Result<ReleaseMetadata, DesktopError> {
        let timeout = Duration::from_millis(UPDATE_CHECK_TIMEOUT_MS);
        let no_redirect_client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(timeout)
            .user_agent("FileToolbox-UpdateChecker")
            .build()
            .map_err(|error| {
                DesktopError::new(
                    "UPDATE_CHECK_FAILED",
                    format!("初始化更新客户端失败: {error}"),
                )
            })?;

        if let Some((mut metadata, assets)) = Self::latest_by_id(&no_redirect_client).await {
            // A rename can change the project path. Preserve the link, but do not
            // permit in-app installs from a different release channel.
            if self.is_supported()
                && metadata.url == release_page_url(Some(&metadata.version))
                && compare_versions(&metadata.version, &self.current_version)? > 0
            {
                if let Ok(client) = reqwest::Client::builder()
                    .timeout(timeout)
                    .user_agent("FileToolbox-UpdateChecker")
                    .redirect(asset_redirect_policy())
                    .build()
                {
                    metadata.download =
                        resolve_verified_download_target(&client, &metadata.version, &assets).await;
                }
            }
            return Ok(metadata);
        }

        let response = no_redirect_client
            .head(GITHUB_LATEST_RELEASE)
            .header("Accept", "text/html")
            .send()
            .await
            .map_err(|error| {
                if error.is_timeout() {
                    DesktopError::new("UPDATE_CHECK_FAILED", "检查更新超时，请检查网络后重试")
                } else {
                    DesktopError::new(
                        "UPDATE_CHECK_FAILED",
                        "暂时无法连接 GitHub，请检查网络或代理设置后重试。",
                    )
                }
            })?;

        let status_code = response.status().as_u16();
        let location = response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        if !(300..400).contains(&status_code) {
            return Err(DesktopError::new(
                "UPDATE_CHECK_FAILED",
                format!("GitHub 最新版本响应异常: HTTP {status_code}"),
            ));
        }
        let Some(location) = location else {
            return Err(DesktopError::new(
                "UPDATE_CHECK_FAILED",
                format!("GitHub 最新版本响应异常: HTTP {status_code}"),
            ));
        };
        let resolved_url = Url::parse(GITHUB_LATEST_RELEASE)
            .and_then(|base| base.join(&location))
            .map(|u| u.to_string())
            .map_err(|_| DesktopError::new("UPDATE_CHECK_FAILED", "最新版本跳转地址无效"))?;
        let latest = latest_release_version_from_url(&resolved_url)?;
        let url = release_page_url(Some(&latest));

        Ok(ReleaseMetadata {
            name: format!("FileKit {latest}"),
            version: latest,
            body: String::new(),
            url,
            download: None,
        })
    }

    pub async fn download(&self) -> Result<AppUpdateStatus, DesktopError> {
        if !self.is_supported() {
            return Ok(self.unsupported_status().await);
        }
        let Ok(_guard) = self.operation.try_lock() else {
            return Ok(self.inner.lock().await.status.clone());
        };
        let target = {
            let inner = self.inner.lock().await;
            if inner.status.state == AppUpdateState::Downloaded {
                return Ok(inner.status.clone());
            }
            let can_download = inner.status.state == AppUpdateState::Available
                || (inner.status.state == AppUpdateState::Error && inner.status.latest.is_some());
            if !can_download {
                return Err(DesktopError::new(
                    "UPDATE_NOT_AVAILABLE",
                    "请先检查更新并确认存在新版本",
                ));
            }
            match inner.download_target.clone() {
                Some(target) => target,
                None => {
                    return Err(DesktopError::new(
                        "UPDATE_VERIFY_FAILED",
                        "该版本未提供已校验的安装包清单，请前往发布页手动下载",
                    ))
                }
            }
        };

        self.publish(|status| {
            status.state = AppUpdateState::Downloading;
            status.error = None;
            status.percent = Some(0.0);
            status.transferred = Some(0);
            status.total = Some(target.expected_size.unwrap_or(0));
            status.bytes_per_second = Some(0);
        })
        .await;

        match self.perform_verified_download(&target).await {
            Ok(downloaded) => {
                {
                    let mut inner = self.inner.lock().await;
                    inner.downloaded_file = Some(downloaded);
                }
                let status = self
                    .publish(|status| {
                        status.state = AppUpdateState::Downloaded;
                        status.percent = Some(100.0);
                        status.error = None;
                    })
                    .await;
                Ok(status)
            }
            Err(error) => {
                let status = self
                    .publish(|status| {
                        status.state = AppUpdateState::Error;
                        status.error = Some(error.message);
                    })
                    .await;
                Ok(status)
            }
        }
    }

    async fn perform_verified_download(
        &self,
        target: &VerifiedDownloadTarget,
    ) -> Result<DownloadedInstaller, DesktopError> {
        let safe_url = validate_release_download_url(&target.download_url)?;
        let safe_name = Path::new(&target.file_name)
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| n.to_ascii_lowercase().ends_with(".exe"))
            .ok_or_else(|| DesktopError::new("UPDATE_DOWNLOAD_FAILED", "更新安装包文件名无效"))?;

        fs::create_dir_all(&self.updates_dir).map_err(|error| {
            DesktopError::new(
                "UPDATE_DOWNLOAD_FAILED",
                format!("无法创建更新缓存目录: {error}"),
            )
        })?;
        let final_path = self.updates_dir.join(safe_name);
        let temp_path = self
            .updates_dir
            .join(format!("{safe_name}.{}.tmp", Uuid::new_v4()));

        let client = reqwest::Client::builder()
            .redirect(asset_redirect_policy())
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(60))
            .user_agent("FileToolbox-UpdateChecker")
            .build()
            .map_err(|error| {
                DesktopError::new(
                    "UPDATE_DOWNLOAD_FAILED",
                    format!("初始化下载客户端失败: {error}"),
                )
            })?;

        let response = client.get(&safe_url).send().await.map_err(|_| {
            DesktopError::new(
                "UPDATE_DOWNLOAD_FAILED",
                "无法连接更新下载服务，请检查网络后重试。",
            )
        })?;
        if !response.status().is_success() {
            return Err(DesktopError::new(
                "UPDATE_DOWNLOAD_FAILED",
                format!("下载更新失败: HTTP {}", response.status().as_u16()),
            ));
        }

        let total = target
            .expected_size
            .or(response.content_length())
            .unwrap_or(0);
        if response.content_length().is_some_and(|len| len != total) {
            return Err(DesktopError::new(
                "UPDATE_VERIFY_FAILED",
                "下载文件大小与更新清单不符",
            ));
        }
        let mut stream = response.bytes_stream();
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
            .map_err(|error| {
                DesktopError::new(
                    "UPDATE_DOWNLOAD_FAILED",
                    format!("无法创建临时更新文件: {error}"),
                )
            })?;
        let mut hasher = Sha512::new();
        let mut transferred: u64 = 0;
        let started = Instant::now();
        let mut last_emit = Instant::now();

        let download_result: Result<(), DesktopError> = async {
            while let Some(chunk) = stream.next().await {
                let bytes = chunk.map_err(|_| {
                    DesktopError::new("UPDATE_DOWNLOAD_FAILED", "下载中断，请重新检查更新后再试。")
                })?;
                if total > 0 && transferred.saturating_add(bytes.len() as u64) > total {
                    return Err(DesktopError::new(
                        "UPDATE_VERIFY_FAILED",
                        "收到的数据超过更新清单标明的大小",
                    ));
                }
                file.write_all(&bytes).map_err(|error| {
                    DesktopError::new(
                        "UPDATE_DOWNLOAD_FAILED",
                        format!("写入更新文件失败: {error}"),
                    )
                })?;
                hasher.update(&bytes);
                transferred = transferred.saturating_add(bytes.len() as u64);
                if last_emit.elapsed() >= Duration::from_millis(200) {
                    last_emit = Instant::now();
                    let elapsed = started.elapsed().as_secs_f64().max(0.001);
                    let bps = (transferred as f64 / elapsed) as u64;
                    let percent = if total > 0 {
                        ((transferred as f64 / total as f64) * 100.0).clamp(0.0, 100.0)
                    } else {
                        0.0
                    };
                    self.publish(|status| {
                        status.state = AppUpdateState::Downloading;
                        status.percent = Some(percent);
                        status.transferred = Some(transferred);
                        status.total = Some(total);
                        status.bytes_per_second = Some(bps);
                        status.error = None;
                    })
                    .await;
                }
            }
            file.sync_all().map_err(|error| {
                DesktopError::new(
                    "UPDATE_DOWNLOAD_FAILED",
                    format!("刷盘更新文件失败: {error}"),
                )
            })?;
            Ok(())
        }
        .await;

        drop(file);
        if let Err(error) = download_result {
            let _ = fs::remove_file(&temp_path);
            return Err(error);
        }

        let actual_sha512 = hex::encode(hasher.finalize());
        if !actual_sha512.eq_ignore_ascii_case(&target.sha512_hex) {
            let _ = fs::remove_file(&temp_path);
            return Err(DesktopError::new(
                "UPDATE_VERIFY_FAILED",
                "下载的更新包 SHA-512 校验失败，已删除损坏文件",
            ));
        }

        filekit_core::atomic::replace_file_atomic(&temp_path, &final_path).map_err(|error| {
            let _ = fs::remove_file(&temp_path);
            DesktopError::new(
                "UPDATE_DOWNLOAD_FAILED",
                format!("保存更新安装包失败: {error}"),
            )
        })?;

        Ok(DownloadedInstaller {
            path: final_path,
            sha512_hex: target.sha512_hex.clone(),
        })
    }

    pub async fn prepare_install(&self) -> Result<DownloadedInstaller, DesktopError> {
        let _guard = self.operation.lock().await;
        let downloaded = {
            let inner = self.inner.lock().await;
            if inner.status.state != AppUpdateState::Downloaded {
                return Err(DesktopError::new("UPDATE_NOT_READY", "更新尚未下载完成"));
            }
            inner
                .downloaded_file
                .clone()
                .ok_or_else(|| DesktopError::new("UPDATE_NOT_READY", "找不到已下载的更新安装包"))?
        };
        if let Err(error) = verify_file_sha512(&downloaded.path, &downloaded.sha512_hex) {
            self.inner.lock().await.downloaded_file = None;
            self.mark_error(error.message.clone()).await;
            return Err(error);
        }
        self.publish(|status| {
            status.state = AppUpdateState::Installing;
            status.error = None;
        })
        .await;
        Ok(downloaded)
    }

    pub async fn mark_error(&self, message: impl Into<String>) -> AppUpdateStatus {
        let message = message.into();
        self.publish(|status| {
            status.state = AppUpdateState::Error;
            status.error = Some(message);
        })
        .await
    }

    /// Restore the verified `Downloaded` state when launching the installer fails
    /// (e.g. user cancelled the Windows UAC elevation prompt) so the user can retry
    /// installing without re-downloading.
    pub async fn restore_downloaded(&self, message: impl Into<String>) -> AppUpdateStatus {
        let message = message.into();
        let has_file = self
            .inner
            .lock()
            .await
            .downloaded_file
            .as_ref()
            .is_some_and(|f| f.path.is_file());
        self.publish(|status| {
            status.state = if has_file {
                AppUpdateState::Downloaded
            } else {
                AppUpdateState::Error
            };
            status.error = Some(message);
        })
        .await
    }

    #[cfg(test)]
    pub(crate) async fn set_test_state(
        &self,
        mutate: impl FnOnce(&mut AppUpdateStatus),
        target: Option<VerifiedDownloadTarget>,
        downloaded: Option<DownloadedInstaller>,
    ) -> AppUpdateStatus {
        let status = {
            let mut inner = self.inner.lock().await;
            mutate(&mut inner.status);
            self.base_status(&mut inner.status);
            if target.is_some() {
                inner.download_target = target;
            }
            if downloaded.is_some() {
                inner.downloaded_file = downloaded;
            }
            inner.status.clone()
        };
        self.sink.emit(status.clone());
        status
    }
}

async fn resolve_verified_download_target(
    client: &reqwest::Client,
    latest_version: &str,
    assets: &[serde_json::Value],
) -> Option<VerifiedDownloadTarget> {
    let latest_yml_asset = assets.iter().find(|asset| {
        asset
            .get("name")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|name| name == TAURI_MANIFEST)
    })?;
    let yml_url = latest_yml_asset
        .get("browser_download_url")
        .and_then(serde_json::Value::as_str)?;
    if yml_url != format!("{GITHUB_RELEASES}/download/v{latest_version}/{TAURI_MANIFEST}") {
        return None;
    }
    let safe_yml_url = validate_release_download_url(yml_url).ok()?;
    let yml_text = client
        .get(&safe_yml_url)
        .send()
        .await
        .ok()?
        .text()
        .await
        .ok()?;
    tauri_installer_from_manifest(latest_version, assets, &yml_text)
}

fn tauri_installer_from_manifest(
    latest_version: &str,
    assets: &[serde_json::Value],
    text: &str,
) -> Option<VerifiedDownloadTarget> {
    let parsed = parse_latest_yml(text).ok()?;
    let expected_name = format!("FileKit-{latest_version}-Tauri-x64-setup.exe");
    let legacy_name = format!("File-Toolbox-{latest_version}-Tauri-x64-setup.exe");
    if parsed.version != latest_version
        || (parsed.path != expected_name && parsed.path != legacy_name)
        || !cfg!(target_arch = "x86_64")
    {
        return None;
    }
    let installer_asset = assets.iter().find(|asset| {
        asset
            .get("name")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|name| name == parsed.path)
    })?;
    let installer_url = installer_asset
        .get("browser_download_url")
        .and_then(serde_json::Value::as_str)?;
    if installer_url
        != format!(
            "{GITHUB_RELEASES}/download/v{latest_version}/{}",
            parsed.path
        )
    {
        return None;
    }
    let safe_installer_url = validate_release_download_url(installer_url).ok()?;
    let asset_size = installer_asset
        .get("size")
        .and_then(serde_json::Value::as_u64)?;
    if asset_size == 0 || Some(asset_size) != parsed.size {
        return None;
    }
    Some(VerifiedDownloadTarget {
        file_name: parsed.path,
        download_url: safe_installer_url,
        sha512_hex: parsed.sha512_hex,
        expected_size: Some(asset_size),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    #[derive(Default)]
    struct RecordingUpdateSink(StdMutex<Vec<AppUpdateStatus>>);

    impl UpdateStatusSink for RecordingUpdateSink {
        fn emit(&self, status: AppUpdateStatus) {
            self.0.lock().unwrap().push(status);
        }
    }

    #[test]
    fn published_release_requires_a_consistent_public_github_tag() {
        let release = serde_json::json!({
            "tag_name": "v3.0.1",
            "html_url": "https://github.com/LuneInk/file-toolbox/releases/tag/v3.0.1",
            "draft": false,
            "prerelease": false,
            "body": "What's new",
            "assets": [{"name":"latest-tauri.yml"}]
        });
        let parse = |input| {
            serde_json::from_value::<PublishedRelease>(input)
                .unwrap()
                .into_metadata()
        };
        let (info, assets) = parse(release.clone()).unwrap();
        assert_eq!(info.version, "3.0.1");
        assert_eq!(info.name, "FileKit 3.0.1");
        assert_eq!(info.body, "What's new");
        assert_eq!(assets.len(), 1);
        for flag in ["draft", "prerelease"] {
            let mut candidate = release.clone();
            candidate[flag] = true.into();
            assert!(parse(candidate).is_none());
        }
        for url in [
            "https://github.com/LuneInk/file-toolbox/releases/tag/v3.0.2",
            "https://github.com/LuneInk/file-toolbox/releases/latest",
            "https://outside.invalid/LuneInk/file-toolbox/releases/tag/v3.0.1",
            "https://user@github.com/LuneInk/file-toolbox/releases/tag/v3.0.1",
            "http://github.com/LuneInk/file-toolbox/releases/tag/v3.0.1",
        ] {
            let mut candidate = release.clone();
            candidate["html_url"] = url.into();
            assert!(parse(candidate).is_none());
        }
        let mut renamed = release;
        let new_url = "https://github.com/renamed/FileKit/releases/tag/v3.0.1";
        renamed["html_url"] = new_url.into();
        let (info, _) = parse(renamed).unwrap();
        assert_eq!(info.url, new_url);
        assert_ne!(info.url, release_page_url(Some(&info.version)));
        assert!(info.download.is_none());
    }

    #[test]
    fn manifest_cannot_link_a_different_project_or_tag() {
        let name = "FileKit-3.0.1-Tauri-x64-setup.exe";
        let manifest = format!(
            "version: 3.0.1\npath: {name}\nsize: 32\nsha512: {}\n",
            "ab".repeat(64)
        );
        for project in [
            "https://github.com/unrelated/file-toolbox/releases/download/v3.0.1",
            "https://github.com/LuneInk/file-toolbox/releases/download/v3.0.0",
        ] {
            let assets = [serde_json::json!({
                "name":name,"size":32,"browser_download_url":format!("{project}/{name}")
            })];
            assert!(tauri_installer_from_manifest("3.0.1", &assets, &manifest).is_none());
        }
    }

    #[test]
    fn release_url_parsing_enforces_luneink_repo() {
        let tag = "https://github.com/LuneInk/file-toolbox/releases/tag/v2.8.0";
        assert_eq!(release_page_url(Some("2.8.0")), tag);
        assert_eq!(latest_release_version_from_url(tag).unwrap(), "2.8.0");
        assert!(latest_release_version_from_url(
            "https://github.com/another-owner/file-toolbox/releases/tag/v2.8.0"
        )
        .is_err());
        assert!(latest_release_version_from_url(
            "http://github.com/LuneInk/file-toolbox/releases/tag/v2.8.0"
        )
        .is_err());
    }

    #[test]
    fn version_comparison_handles_semver_and_rejects_malformed() {
        assert_eq!(compare_versions("2.8.0", "2.7.1").unwrap(), 1);
        assert_eq!(compare_versions("2.7.1", "2.7.1").unwrap(), 0);
        assert_eq!(compare_versions("2.7.0", "2.7.1").unwrap(), -1);
        assert!(compare_versions("not-a-version", "2.7.1").is_err());
    }

    #[test]
    fn parses_latest_yml_and_verifies_sha512() {
        let temp = tempfile::tempdir().unwrap();
        let installer = temp.path().join("File.Toolbox-2.8.0-x64-setup.exe");
        let payload = b"fake-nsis-installer-bytes";
        fs::write(&installer, payload).unwrap();
        let digest = Sha512::digest(payload);
        let b64 = BASE64_STANDARD.encode(digest);
        let yml = format!(
            "version: 2.8.0\nfiles:\n  - url: File.Toolbox-2.8.0-x64-setup.exe\n    sha512: {b64}\n    size: {}\npath: File.Toolbox-2.8.0-x64-setup.exe\nsha512: {b64}\n",
            payload.len()
        );
        let parsed = parse_latest_yml(&yml).unwrap();
        assert_eq!(parsed.version, "2.8.0");
        assert_eq!(parsed.path, "File.Toolbox-2.8.0-x64-setup.exe");
        assert_eq!(parsed.size, Some(payload.len() as u64));
        verify_file_sha512(&installer, &parsed.sha512_hex).unwrap();

        fs::write(&installer, b"tampered").unwrap();
        assert!(verify_file_sha512(&installer, &parsed.sha512_hex).is_err());
    }

    #[tokio::test]
    async fn portable_status_preserves_discovered_release_and_check_never_resets_active_states() {
        let sink = Arc::new(RecordingUpdateSink::default());
        let manager = UpdateManager::new("2.7.1", AppPackageType::Portable, sink);
        manager
            .set_test_state(
                |s| {
                    s.state = AppUpdateState::Available;
                    s.latest = Some("2.8.0".into());
                },
                None,
                None,
            )
            .await;
        let status = manager.get_status().await;
        assert_eq!(status.state, AppUpdateState::Available);
        assert_eq!(status.latest.as_deref(), Some("2.8.0"));
        assert!(!status.supported);
        assert!(status.portable);

        for active in [
            AppUpdateState::Downloading,
            AppUpdateState::Downloaded,
            AppUpdateState::Installing,
        ] {
            manager
                .set_test_state(
                    |s| {
                        s.state = active;
                        s.percent = Some(63.0);
                    },
                    None,
                    None,
                )
                .await;
            let checked = manager.check().await;
            assert_eq!(checked.state, active);
            assert_eq!(checked.percent, Some(63.0));
        }
    }

    #[test]
    fn update_target_requires_matching_tauri_flavor_version_and_size() {
        let resolve = |name: &str, version: &str, size: u64| {
            let assets = [serde_json::json!({
                "name":name, "size":12,
                "browser_download_url":format!("{GITHUB_RELEASES}/download/v2.8.0/{name}")
            })];
            let manifest = format!(
                "version: {version}\npath: {name}\nsha512: {}\nsize: {size}\n",
                "01".repeat(64)
            );
            tauri_installer_from_manifest("2.8.0", &assets, &manifest)
        };
        let native = "FileKit-2.8.0-Tauri-x64-setup.exe";
        let legacy = "File-Toolbox-2.8.0-Tauri-x64-setup.exe";
        assert_eq!(
            resolve(native, "2.8.0", 12).is_some(),
            cfg!(target_arch = "x86_64")
        );
        assert_eq!(
            resolve(legacy, "2.8.0", 12).is_some(),
            cfg!(target_arch = "x86_64")
        );
        assert!(resolve("FileKit-2.8.0-x64-setup.exe", "2.8.0", 12).is_none());
        assert!(resolve("File.Toolbox-2.8.0-x64-setup.exe", "2.8.0", 12).is_none());
        assert!(resolve(native, "2.8.1", 12).is_none());
        assert!(resolve(native, "2.8.0", 13).is_none());
        assert!(resolve("FileKit-2.7.0-Tauri-x64-setup.exe", "2.8.0", 12).is_none());
    }

    #[test]
    fn only_the_tauri_installer_marker_enables_automatic_updates() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(
            detect_package_type(false, Some(temp.path()), false),
            AppPackageType::Development
        );
        assert_eq!(
            detect_package_type(true, Some(temp.path()), true),
            AppPackageType::Portable
        );
        assert_eq!(
            detect_package_type(true, Some(temp.path()), false),
            AppPackageType::Archive
        );
        for other in [
            ".file-toolbox-installed",
            "Uninstall File Toolbox.exe",
            "uninstall.exe",
        ] {
            fs::write(temp.path().join(other), b"unrelated").unwrap();
            assert_eq!(
                detect_package_type(true, Some(temp.path()), false),
                AppPackageType::Archive
            );
        }
        fs::write(
            temp.path().join(".file-toolbox-tauri-installed"),
            b"installed",
        )
        .unwrap();
        assert_eq!(
            detect_package_type(true, Some(temp.path()), false),
            AppPackageType::Installer
        );
        assert_eq!(
            detect_package_type(true, Some(temp.path()), true),
            AppPackageType::Portable
        );
    }

    #[tokio::test]
    async fn changed_installer_returns_to_error_instead_of_staying_ready() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("installer.exe");
        fs::write(&path, b"changed").unwrap();
        let manager = UpdateManager::new(
            "2.7.1",
            AppPackageType::Installer,
            Arc::new(RecordingUpdateSink::default()),
        );
        manager
            .set_test_state(
                |s| s.state = AppUpdateState::Downloaded,
                None,
                Some(DownloadedInstaller {
                    path,
                    sha512_hex: "00".repeat(64),
                }),
            )
            .await;
        assert!(manager.prepare_install().await.is_err());
        let after = manager.get_status().await;
        assert_eq!(after.state, AppUpdateState::Error);
        assert!(after.error.is_some());
        assert!(manager.prepare_install().await.is_err());
    }
}
