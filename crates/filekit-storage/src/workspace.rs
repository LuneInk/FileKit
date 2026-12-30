use chrono::{SecondsFormat, Utc};
use filekit_core::DesktopError;
use filekit_security::{
    capture_document, relocate_document, validate_input_file, verify_identity, PathAuthorizer,
    PathKind, SavedIdentity, MAX_INPUT_PDF_FILE_SIZE, MAX_REFERENCE_IMAGE_FILE_SIZE,
    MAX_SCAN_PDF_FILE_SIZE, REFERENCE_IMAGE_EXTENSIONS,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::Mutex;

mod review;
pub use review::WorkspaceReview;

const MAX_BYTES: usize = 24 * 1024 * 1024;

const SETTINGS_KEYS: &[&str] = &[
    "action",
    "filename",
    "compression",
    "ocr",
    "ocr_text",
    "language",
    "dpi",
    "quality",
    "image_format",
    "reverse_back",
    "outputDir",
    "prefix",
    "useMaxSegment",
    "options",
    "preset",
    "probePageIndex",
    "quickScanPageLimit",
    "output_mode",
    "chunk_pages",
];

const OPTION_KEYS: &[&str] = &[
    "detection_mode",
    "roi_strict",
    "auto_match",
    "min_segment_pages",
    "dpi",
    "nfeatures",
    "ratio",
    "min_matches",
    "ransac_reproj_threshold",
    "min_inlier_ratio",
    "marker_as_first_page",
    "exclude_marker_page",
    "reference_roi",
    "reference_page_index",
    "qrcode_text_contains",
    "qrcode_no_decode",
    "qrcode_skip_pages",
    "use_roi",
    "qrcode_use_roi",
    "qrcode_max_attempts",
    "qrcode_precheck",
    "max_segment_pages",
    "enable_multithread",
    "enable_gpu",
    "performance_mode",
    "auto_detect_stamp",
    "auto_detect_qrcode",
    "auto_detect_feature",
    "feature_strict",
    "qrcode_dpi_retries",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkspaceScope {
    Workbench,
    Scan,
}

impl WorkspaceScope {
    fn source_byte_limit(self, kind: &str) -> u64 {
        match (self, kind) {
            (Self::Scan, "pdf") => MAX_SCAN_PDF_FILE_SIZE,
            (Self::Workbench, "pdf") => MAX_INPUT_PDF_FILE_SIZE,
            _ => MAX_REFERENCE_IMAGE_FILE_SIZE,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            WorkspaceScope::Workbench => "workbench",
            WorkspaceScope::Scan => "scan",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, DesktopError> {
        match raw {
            "workbench" => Ok(WorkspaceScope::Workbench),
            "scan" => Ok(WorkspaceScope::Scan),
            _ => Err(DesktopError::new("INVALID_WORKSPACE", "工作区类型无效")),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkspaceSource {
    pub path: String,
    pub name: String,
    pub kind: String,
    pub page_count: u64,
    pub size: u64,
    pub signature: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkspacePage {
    pub uid: String,
    pub source: usize,
    pub index: usize,
    pub rotation: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkspaceState {
    pub version: u64,
    pub sources: Vec<WorkspaceSource>,
    pub pages: Vec<WorkspacePage>,
    pub settings: serde_json::Map<String, serde_json::Value>,
    #[serde(rename = "blankIds", skip_serializing_if = "Option::is_none")]
    pub blank_ids: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review: Option<WorkspaceReview>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkspaceSourceStatus {
    pub index: usize,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceLoadResult {
    pub state: Option<WorkspaceState>,
    pub sources: Vec<WorkspaceSourceStatus>,
    pub saved_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkspaceSaveResult {
    #[serde(rename = "savedAt")]
    pub saved_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceIdentity {
    pub canonical: String,
    pub dev: String,
    pub ino: String,
    pub size: String,
    pub mtime_ns: String,
    pub signature: String,
    pub sha256: String,
}

impl WorkspaceIdentity {
    pub fn from_saved(saved: SavedIdentity) -> Result<Self, DesktopError> {
        let sha256 = saved
            .sha256
            .ok_or_else(|| DesktopError::new("INVALID_WORKSPACE", "工作区来源摘要缺失"))?;
        let signature = saved.signature.unwrap_or_else(|| sha256.clone());
        checked_identity(WorkspaceIdentity {
            canonical: saved.canonical,
            dev: saved.dev,
            ino: saved.ino,
            size: saved.size,
            mtime_ns: saved.mtime_ns,
            signature,
            sha256,
        })
    }

    pub fn to_saved(&self) -> SavedIdentity {
        SavedIdentity {
            canonical: self.canonical.clone(),
            dev: self.dev.clone(),
            ino: self.ino.clone(),
            size: self.size.clone(),
            mtime_ns: self.mtime_ns.clone(),
            sha256: Some(self.sha256.clone()),
            signature: Some(self.signature.clone()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredWorkspace {
    version: u64,
    saved_at: String,
    state: WorkspaceState,
    identities: Vec<WorkspaceIdentity>,
}

fn check_string(
    value: &serde_json::Value,
    max: usize,
    allow_empty: bool,
) -> Result<String, DesktopError> {
    let Some(text) = value.as_str() else {
        return Err(DesktopError::new("INVALID_WORKSPACE", "工作区文本无效"));
    };
    if text.len() > max || (!allow_empty && text.is_empty()) || text.contains('\0') {
        return Err(DesktopError::new("INVALID_WORKSPACE", "工作区文本无效"));
    }
    Ok(text.to_owned())
}

fn check_integer(value: &serde_json::Value, max: u64, min: u64) -> Result<u64, DesktopError> {
    let Some(num) = value.as_u64() else {
        return Err(DesktopError::new(
            "INVALID_WORKSPACE",
            "工作区页面或数值无效",
        ));
    };
    if num < min || num > max {
        return Err(DesktopError::new(
            "INVALID_WORKSPACE",
            "工作区页面或数值无效",
        ));
    }
    Ok(num)
}

fn validate_settings(
    value: &serde_json::Value,
    keys: &[&str],
) -> Result<serde_json::Map<String, serde_json::Value>, DesktopError> {
    let Some(raw) = value.as_object() else {
        return Err(DesktopError::new("INVALID_WORKSPACE", "工作区数据格式无效"));
    };
    let mut result = serde_json::Map::new();
    for (key, val) in raw {
        if !keys.iter().any(|allowed| allowed == key) {
            continue;
        }
        if (key == "auto_match" && !matches!(val.as_str(), Some("any" | "all")))
            || (key == "performance_mode"
                && !matches!(
                    val.as_str(),
                    Some("smart" | "eco" | "performance" | "custom")
                ))
            || (matches!(
                key.as_str(),
                "roi_strict" | "qrcode_precheck" | "enable_multithread" | "enable_gpu"
            ) && !val.is_boolean())
            || (matches!(key.as_str(), "min_segment_pages" | "max_segment_pages")
                && !val.as_u64().is_some_and(|n| n <= 10_000))
        {
            return Err(DesktopError::new("INVALID_WORKSPACE", "工作区识别参数无效"));
        }
        if key == "options" {
            let nested = validate_settings(val, OPTION_KEYS)?;
            result.insert(key.clone(), serde_json::Value::Object(nested));
        } else if key == "reference_page_index" {
            let page = check_integer(val, 9_999, 0)?;
            result.insert(key.clone(), serde_json::Value::from(page));
        } else if key == "reference_roi" {
            if val.is_null() {
                result.insert(key.clone(), serde_json::Value::Null);
            } else if let Some(arr) = val.as_array() {
                if arr.len() != 4
                    || !arr.iter().all(|v| {
                        v.as_f64()
                            .is_some_and(|n| n.is_finite() && (0.0..=100_000.0).contains(&n))
                    })
                {
                    return Err(DesktopError::new("INVALID_WORKSPACE", "工作区选区无效"));
                }
                result.insert(key.clone(), serde_json::Value::Array(arr.clone()));
            } else {
                return Err(DesktopError::new("INVALID_WORKSPACE", "工作区选区无效"));
            }
        } else if val.is_boolean() || val.as_f64().is_some_and(f64::is_finite) {
            result.insert(key.clone(), val.clone());
        } else if val.is_string() {
            let text = check_string(val, 4096, true)?;
            result.insert(key.clone(), serde_json::Value::String(text));
        } else {
            return Err(DesktopError::new("INVALID_WORKSPACE", "工作区参数无效"));
        }
    }
    Ok(result)
}

fn checked_identity(identity: WorkspaceIdentity) -> Result<WorkspaceIdentity, DesktopError> {
    for (value, max, allow_empty) in [
        (&identity.canonical, 32768usize, false),
        (&identity.dev, 128, false),
        (&identity.ino, 32768, false),
        (&identity.size, 128, false),
        (&identity.mtime_ns, 128, false),
        (&identity.signature, 256, true),
        (&identity.sha256, 128, false),
    ] {
        if value.len() > max || (!allow_empty && value.is_empty()) || value.contains('\0') {
            return Err(DesktopError::new("INVALID_WORKSPACE", "工作区来源身份无效"));
        }
    }
    Ok(identity)
}

pub fn validate_workspace(value: &serde_json::Value) -> Result<WorkspaceState, DesktopError> {
    let Some(raw) = value.as_object() else {
        return Err(DesktopError::new("INVALID_WORKSPACE", "工作区数据格式无效"));
    };
    let version = raw.get("version").and_then(serde_json::Value::as_u64);
    let raw_sources = raw.get("sources").and_then(serde_json::Value::as_array);
    let raw_pages = raw.get("pages").and_then(serde_json::Value::as_array);
    let (Some(1), Some(raw_sources), Some(raw_pages)) = (version, raw_sources, raw_pages) else {
        return Err(DesktopError::new(
            "INVALID_WORKSPACE",
            "工作区最多支持 3000 份来源、100000 页",
        ));
    };
    if raw_sources.len() > 3000 || raw_pages.len() > 100_000 {
        return Err(DesktopError::new(
            "INVALID_WORKSPACE",
            "工作区最多支持 3000 份来源、100000 页",
        ));
    }

    let mut sources = Vec::with_capacity(raw_sources.len());
    let mut total_source_pages: u64 = 0;
    for entry in raw_sources {
        let Some(s) = entry.as_object() else {
            return Err(DesktopError::new("INVALID_WORKSPACE", "工作区数据格式无效"));
        };
        let kind = s
            .get("kind")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        if kind != "pdf" && kind != "image" {
            return Err(DesktopError::new("INVALID_WORKSPACE", "工作区来源类型无效"));
        }
        let path = check_string(
            s.get("path").unwrap_or(&serde_json::Value::Null),
            32768,
            false,
        )?;
        let name = check_string(
            s.get("name").unwrap_or(&serde_json::Value::Null),
            1024,
            false,
        )?;
        let page_count = check_integer(
            s.get("page_count").unwrap_or(&serde_json::Value::Null),
            100_000,
            0,
        )?;
        let size = check_integer(
            s.get("size").unwrap_or(&serde_json::Value::Null),
            (1u64 << 53) - 1,
            0,
        )?;
        let signature = check_string(
            s.get("signature").unwrap_or(&serde_json::Value::Null),
            256,
            true,
        )?;
        let role = match s.get("role").and_then(serde_json::Value::as_str) {
            Some("document") => Some("document".to_owned()),
            Some("reference") => Some("reference".to_owned()),
            _ => None,
        };
        total_source_pages = total_source_pages.saturating_add(page_count);
        sources.push(WorkspaceSource {
            path,
            name,
            kind: kind.to_owned(),
            page_count,
            size,
            signature,
            role,
        });
    }
    if total_source_pages > 100_000 {
        return Err(DesktopError::new(
            "INVALID_WORKSPACE",
            "工作区来源总页数超过 100000",
        ));
    }

    let mut ids = HashSet::with_capacity(raw_pages.len());
    let mut pages = Vec::with_capacity(raw_pages.len());
    for entry in raw_pages {
        let Some(p) = entry.as_object() else {
            return Err(DesktopError::new("INVALID_WORKSPACE", "工作区数据格式无效"));
        };
        let uid = check_string(p.get("uid").unwrap_or(&serde_json::Value::Null), 100, false)?;
        if !ids.insert(uid.clone()) {
            return Err(DesktopError::new("INVALID_WORKSPACE", "工作区页面标识重复"));
        }
        if sources.is_empty() {
            return Err(DesktopError::new(
                "INVALID_WORKSPACE",
                "工作区页面或数值无效",
            ));
        }
        let source = check_integer(
            p.get("source").unwrap_or(&serde_json::Value::Null),
            (sources.len() - 1) as u64,
            0,
        )? as usize;
        let rotation = check_integer(
            p.get("rotation").unwrap_or(&serde_json::Value::Null),
            270,
            0,
        )?;
        if !rotation.is_multiple_of(90) {
            return Err(DesktopError::new("INVALID_WORKSPACE", "工作区页面旋转无效"));
        }
        if sources[source].page_count == 0 {
            return Err(DesktopError::new(
                "INVALID_WORKSPACE",
                "工作区页面或数值无效",
            ));
        }
        let index = check_integer(
            p.get("index").unwrap_or(&serde_json::Value::Null),
            sources[source].page_count - 1,
            0,
        )? as usize;
        pages.push(WorkspacePage {
            uid,
            source,
            index,
            rotation,
        });
    }

    let settings = validate_settings(
        raw.get("settings").unwrap_or(&serde_json::Value::Null),
        SETTINGS_KEYS,
    )?;

    let blank_ids = if let Some(raw_blanks) = raw.get("blankIds") {
        let Some(arr) = raw_blanks.as_array() else {
            return Err(DesktopError::new("INVALID_WORKSPACE", "工作区标记无效"));
        };
        if arr.len() > 100_000 {
            return Err(DesktopError::new("INVALID_WORKSPACE", "工作区标记无效"));
        }
        let mut filtered = Vec::new();
        for item in arr {
            let id = check_string(item, 100, false)?;
            if ids.contains(&id) {
                filtered.push(id);
            }
        }
        Some(filtered)
    } else {
        None
    };

    let review = raw
        .get("review")
        .filter(|r| !r.is_null())
        .map(|r| review::validate(r, &sources))
        .transpose()?;

    let result = WorkspaceState {
        version: 1,
        sources,
        pages,
        settings,
        blank_ids,
        review,
    };
    let serialized = serde_json::to_vec(&result).map_err(|error| {
        DesktopError::new("INVALID_WORKSPACE", format!("工作区编码失败: {error}"))
    })?;
    if serialized.len() > MAX_BYTES {
        return Err(DesktopError::new("INVALID_WORKSPACE", "工作区数据过大"));
    }
    Ok(result)
}

pub fn atomic_workspace_write(file: &Path, content: &str) -> Result<(), DesktopError> {
    filekit_core::atomic::write_bytes_atomic(file, content.as_bytes()).map_err(|error| {
        DesktopError::new("WORKSPACE_WRITE_FAILED", format!("工作区保存失败: {error}"))
    })
}

pub trait WorkspaceHooks: Send + Sync + 'static {
    fn get_selection_generation(&self, source: &WorkspaceSource) -> Option<u64>;
    fn capture(
        &self,
        scope: WorkspaceScope,
        source: &WorkspaceSource,
    ) -> Result<WorkspaceIdentity, DesktopError>;
    fn verify(
        &self,
        source: &WorkspaceSource,
        identity: &WorkspaceIdentity,
    ) -> (String, Option<String>);
    fn relocate(
        &self,
        scope: WorkspaceScope,
        source: &WorkspaceSource,
        identity: &WorkspaceIdentity,
        new_path: &str,
    ) -> Result<(WorkspaceSource, WorkspaceIdentity), DesktopError>;
    fn atomic_write(&self, path: &Path, content: &str) -> Result<(), DesktopError> {
        atomic_workspace_write(path, content)
    }
}

pub struct ProductionWorkspaceHooks {
    authorizer: Arc<PathAuthorizer>,
}

impl ProductionWorkspaceHooks {
    pub fn new(authorizer: Arc<PathAuthorizer>) -> Self {
        Self { authorizer }
    }
}

impl WorkspaceHooks for ProductionWorkspaceHooks {
    fn get_selection_generation(&self, source: &WorkspaceSource) -> Option<u64> {
        self.authorizer.selection_generation(&source.path)
    }

    fn capture(
        &self,
        scope: WorkspaceScope,
        source: &WorkspaceSource,
    ) -> Result<WorkspaceIdentity, DesktopError> {
        if !self.authorizer.is_authorized_path(&source.path) {
            return Err(DesktopError::new(
                "PATH_NOT_AUTHORIZED",
                "工作区来源尚未授权",
            ));
        }
        let identity = capture_document(&source.path, scope.source_byte_limit(&source.kind))?;
        if !self.authorizer.is_authorized_path(&source.path)
            || (!source.signature.is_empty()
                && identity.sha256.as_deref() != Some(source.signature.as_str()))
        {
            return Err(DesktopError::new(
                "PATH_NOT_AUTHORIZED",
                "源文件已变化，请重新导入",
            ));
        }
        WorkspaceIdentity::from_saved(identity)
    }

    fn verify(
        &self,
        source: &WorkspaceSource,
        identity: &WorkspaceIdentity,
    ) -> (String, Option<String>) {
        let saved = identity.to_saved();
        match verify_identity(&source.path, &saved, PathKind::File) {
            Ok(()) => {
                if !source.signature.is_empty() && source.signature != identity.sha256 {
                    return ("changed".into(), Some("来源签名与工作区不一致".into()));
                }
                self.authorizer
                    .grant_saved(&source.path, &saved, PathKind::File);
                ("ready".into(), None)
            }
            Err(error) => {
                let status = if error.code == "PATH_NOT_FOUND" {
                    "missing"
                } else {
                    "changed"
                };
                (status.into(), Some(error.message))
            }
        }
    }

    fn relocate(
        &self,
        scope: WorkspaceScope,
        source: &WorkspaceSource,
        identity: &WorkspaceIdentity,
        new_path: &str,
    ) -> Result<(WorkspaceSource, WorkspaceIdentity), DesktopError> {
        if !self.authorizer.is_authorized_path(new_path) {
            return Err(DesktopError::new(
                "PATH_NOT_AUTHORIZED",
                "请通过文件选择框重新定位",
            ));
        }
        let exts: &[&str] = if source.kind == "pdf" {
            &["pdf"]
        } else {
            REFERENCE_IMAGE_EXTENSIONS
        };
        let limit = scope.source_byte_limit(&source.kind);
        validate_input_file(new_path, exts, Some(limit))
            .map_err(|error| DesktopError::new("PATH_NOT_AUTHORIZED", error.message))?;
        let replacement = relocate_document(new_path, &identity.to_saved(), limit)?;
        self.authorizer
            .grant_saved(new_path, &replacement, PathKind::File);
        let size = replacement.size.parse::<u64>().unwrap_or(source.size);
        let sha256 = replacement.sha256.clone().unwrap_or_default();
        let name = Path::new(new_path)
            .file_name()
            .map(|value| value.to_string_lossy().into_owned())
            .unwrap_or_else(|| source.name.clone());
        let updated_source = WorkspaceSource {
            path: new_path.to_owned(),
            name,
            signature: sha256,
            size,
            ..source.clone()
        };
        Ok((updated_source, WorkspaceIdentity::from_saved(replacement)?))
    }
}

#[derive(Default)]
struct StoreQueueState {
    errors: HashMap<WorkspaceScope, DesktopError>,
    captured_selections: HashMap<WorkspaceScope, HashMap<String, u64>>,
}

pub struct WorkspaceStore {
    directory: PathBuf,
    hooks: Arc<dyn WorkspaceHooks>,
    queue: Mutex<StoreQueueState>,
}

impl WorkspaceStore {
    pub fn new(directory: PathBuf, hooks: Arc<dyn WorkspaceHooks>) -> Self {
        Self {
            directory,
            hooks,
            queue: Mutex::new(StoreQueueState::default()),
        }
    }

    fn scope_file(&self, scope: WorkspaceScope) -> PathBuf {
        self.directory.join(format!("{}.json", scope.as_str()))
    }

    fn read_stored(&self, scope: WorkspaceScope) -> Result<Option<StoredWorkspace>, DesktopError> {
        let file = self.scope_file(scope);
        let metadata = match fs::metadata(&file) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(DesktopError::new(
                    "WORKSPACE_READ_FAILED",
                    format!("无法读取工作区文件: {error}"),
                ))
            }
        };
        if metadata.len() as usize > MAX_BYTES * 2 {
            return Err(DesktopError::new("INVALID_WORKSPACE", "工作区保存文件过大"));
        }
        let content = fs::read_to_string(&file).map_err(|error| {
            DesktopError::new(
                "WORKSPACE_READ_FAILED",
                format!("无法读取工作区文件: {error}"),
            )
        })?;
        let raw_val: serde_json::Value = serde_json::from_str(&content)
            .map_err(|_| DesktopError::new("INVALID_WORKSPACE", "工作区保存文件无效"))?;
        let Some(raw) = raw_val.as_object() else {
            return Err(DesktopError::new("INVALID_WORKSPACE", "工作区保存文件无效"));
        };
        if raw.get("version").and_then(serde_json::Value::as_u64) != Some(1) {
            return Err(DesktopError::new("INVALID_WORKSPACE", "工作区保存文件无效"));
        }
        let Some(raw_identities) = raw.get("identities").and_then(serde_json::Value::as_array)
        else {
            return Err(DesktopError::new("INVALID_WORKSPACE", "工作区保存文件无效"));
        };
        let state = validate_workspace(raw.get("state").unwrap_or(&serde_json::Value::Null))?;
        if raw_identities.len() != state.sources.len() {
            return Err(DesktopError::new("INVALID_WORKSPACE", "工作区来源身份缺失"));
        }
        let saved_at = check_string(
            raw.get("savedAt").unwrap_or(&serde_json::Value::Null),
            100,
            false,
        )?;
        let mut identities = Vec::with_capacity(raw_identities.len());
        for entry in raw_identities {
            let parsed: WorkspaceIdentity = serde_json::from_value(entry.clone())
                .map_err(|_| DesktopError::new("INVALID_WORKSPACE", "工作区来源身份无效"))?;
            identities.push(checked_identity(parsed)?);
        }
        Ok(Some(StoredWorkspace {
            version: 1,
            saved_at,
            state,
            identities,
        }))
    }

    fn write_stored(
        &self,
        scope: WorkspaceScope,
        stored: &StoredWorkspace,
    ) -> Result<(), DesktopError> {
        fs::create_dir_all(&self.directory).map_err(|error| {
            DesktopError::new(
                "WORKSPACE_WRITE_FAILED",
                format!("无法创建工作区目录: {error}"),
            )
        })?;
        let content = serde_json::to_string(stored).map_err(|error| {
            DesktopError::new("WORKSPACE_WRITE_FAILED", format!("工作区编码失败: {error}"))
        })?;
        self.hooks.atomic_write(&self.scope_file(scope), &content)
    }

    fn build_load_result(&self, stored: Option<StoredWorkspace>) -> WorkspaceLoadResult {
        let Some(stored) = stored else {
            return WorkspaceLoadResult {
                state: None,
                sources: Vec::new(),
                saved_at: None,
            };
        };
        let sources = stored
            .state
            .sources
            .iter()
            .enumerate()
            .map(|(index, source)| {
                let (status, message) = self.hooks.verify(source, &stored.identities[index]);
                WorkspaceSourceStatus {
                    index,
                    path: source.path.clone(),
                    role: source.role.clone(),
                    status,
                    message,
                }
            })
            .collect();
        WorkspaceLoadResult {
            state: Some(stored.state),
            sources,
            saved_at: Some(stored.saved_at),
        }
    }

    pub async fn save(
        &self,
        scope: WorkspaceScope,
        input: &serde_json::Value,
    ) -> Result<WorkspaceSaveResult, DesktopError> {
        let state = validate_workspace(input)?;
        let mut guard = self.queue.lock().await;
        let outcome: Result<WorkspaceSaveResult, DesktopError> = (|| {
            let previous = self.read_stored(scope)?;
            let mut known: HashMap<String, WorkspaceIdentity> = HashMap::new();
            if let Some(prev) = previous {
                for (source, identity) in prev.state.sources.into_iter().zip(prev.identities) {
                    known.insert(format!("{}\0{}", source.path, source.signature), identity);
                }
            }
            let mut identities = Vec::with_capacity(state.sources.len());
            let mut generations = HashMap::new();
            for source in &state.sources {
                let key = format!("{}\0{}", source.path, source.signature);
                let generation = self.hooks.get_selection_generation(source);
                let selected_again = generation.is_some_and(|gen| {
                    guard
                        .captured_selections
                        .get(&scope)
                        .and_then(|map| map.get(&key))
                        .copied()
                        != Some(gen)
                });
                let identity = if !selected_again {
                    if let Some(existing) = known.get(&key) {
                        existing.clone()
                    } else {
                        checked_identity(self.hooks.capture(scope, source)?)?
                    }
                } else {
                    checked_identity(self.hooks.capture(scope, source)?)?
                };
                identities.push(identity);
                if let Some(gen) = generation {
                    generations.insert(key, gen);
                }
            }
            let saved_at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
            let stored = StoredWorkspace {
                version: 1,
                saved_at: saved_at.clone(),
                state,
                identities,
            };
            self.write_stored(scope, &stored)?;
            guard.captured_selections.insert(scope, generations);
            Ok(WorkspaceSaveResult { saved_at })
        })();
        match &outcome {
            Ok(_) => {
                guard.errors.remove(&scope);
            }
            Err(error) => {
                guard.errors.insert(scope, error.clone());
            }
        }
        outcome
    }

    pub async fn load(&self, scope: WorkspaceScope) -> Result<WorkspaceLoadResult, DesktopError> {
        let _guard = self.queue.lock().await;
        let stored = self.read_stored(scope)?;
        Ok(self.build_load_result(stored))
    }

    pub async fn clear(&self, scope: WorkspaceScope) -> Result<(), DesktopError> {
        let mut guard = self.queue.lock().await;
        let result = match fs::remove_file(self.scope_file(scope)) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(DesktopError::new(
                "WORKSPACE_WRITE_FAILED",
                format!("无法清空工作区: {error}"),
            )),
        };
        match &result {
            Ok(()) => {
                guard.errors.remove(&scope);
                guard.captured_selections.remove(&scope);
            }
            Err(error) => {
                guard.errors.insert(scope, error.clone());
            }
        }
        result
    }

    pub async fn flush(&self) -> Result<(), DesktopError> {
        let guard = self.queue.lock().await;
        if let Some(error) = guard.errors.values().next() {
            return Err(error.clone());
        }
        Ok(())
    }

    pub async fn relocate(
        &self,
        scope: WorkspaceScope,
        index: usize,
        new_path: &str,
    ) -> Result<WorkspaceLoadResult, DesktopError> {
        let mut guard = self.queue.lock().await;
        let outcome: Result<WorkspaceLoadResult, DesktopError> = (|| {
            let mut stored = self
                .read_stored(scope)?
                .ok_or_else(|| DesktopError::new("INVALID_WORKSPACE", "没有已保存的工作区"))?;
            if index >= stored.state.sources.len() || new_path.is_empty() || new_path.len() > 32768
            {
                return Err(DesktopError::new("INVALID_WORKSPACE", "工作区来源索引无效"));
            }
            let (updated_source, updated_identity) = self.hooks.relocate(
                scope,
                &stored.state.sources[index],
                &stored.identities[index],
                new_path,
            )?;
            stored.state.sources[index] = updated_source;
            stored.identities[index] = checked_identity(updated_identity)?;
            let state_val = serde_json::to_value(&stored.state).map_err(|error| {
                DesktopError::new("INVALID_WORKSPACE", format!("工作区编码失败: {error}"))
            })?;
            stored.state = validate_workspace(&state_val)?;
            stored.saved_at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
            self.write_stored(scope, &stored)?;
            Ok(self.build_load_result(Some(stored)))
        })();
        match &outcome {
            Ok(_) => {
                guard.errors.remove(&scope);
            }
            Err(error) => {
                guard.errors.insert(scope, error.clone());
            }
        }
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

    #[test]
    fn only_the_scan_workspace_accepts_large_pdfs() {
        use WorkspaceScope::{Scan, Workbench};
        assert_eq!(Scan.source_byte_limit("pdf"), MAX_SCAN_PDF_FILE_SIZE);
        assert_eq!(Workbench.source_byte_limit("pdf"), MAX_INPUT_PDF_FILE_SIZE);
        for scope in [Scan, Workbench] {
            assert_eq!(
                scope.source_byte_limit("image"),
                MAX_REFERENCE_IMAGE_FILE_SIZE
            );
        }
    }

    struct MockHooks {
        allow_capture: AtomicBool,
        fail_write: AtomicBool,
        generation: AtomicU64,
        captures: AtomicUsize,
    }

    impl Default for MockHooks {
        fn default() -> Self {
            Self {
                allow_capture: AtomicBool::new(true),
                fail_write: AtomicBool::new(false),
                generation: AtomicU64::new(0),
                captures: AtomicUsize::new(0),
            }
        }
    }

    impl WorkspaceHooks for MockHooks {
        fn get_selection_generation(&self, _source: &WorkspaceSource) -> Option<u64> {
            let gen = self.generation.load(Ordering::Acquire);
            if gen == 0 {
                None
            } else {
                Some(gen)
            }
        }

        fn capture(
            &self,
            _scope: WorkspaceScope,
            source: &WorkspaceSource,
        ) -> Result<WorkspaceIdentity, DesktopError> {
            if !self.allow_capture.load(Ordering::Acquire) {
                return Err(DesktopError::new(
                    "PATH_NOT_AUTHORIZED",
                    "Unauthorized source",
                ));
            }
            self.captures.fetch_add(1, Ordering::AcqRel);
            Ok(WorkspaceIdentity {
                canonical: source.path.clone(),
                dev: "1".into(),
                ino: source.path.clone(),
                size: source.size.to_string(),
                mtime_ns: "2".into(),
                signature: source.signature.clone(),
                sha256: "a".repeat(64),
            })
        }

        fn verify(
            &self,
            source: &WorkspaceSource,
            _identity: &WorkspaceIdentity,
        ) -> (String, Option<String>) {
            if source.path.ends_with("0.pdf") {
                ("missing".into(), Some("missing".into()))
            } else if source.path.ends_with("1.pdf") {
                ("changed".into(), Some("changed".into()))
            } else {
                ("ready".into(), None)
            }
        }

        fn relocate(
            &self,
            _scope: WorkspaceScope,
            source: &WorkspaceSource,
            identity: &WorkspaceIdentity,
            new_path: &str,
        ) -> Result<(WorkspaceSource, WorkspaceIdentity), DesktopError> {
            if new_path.contains("wrong") {
                return Err(DesktopError::new("PATH_NOT_AUTHORIZED", "内容不一致"));
            }
            let mut updated_src = source.clone();
            updated_src.path = new_path.to_owned();
            let mut updated_id = identity.clone();
            updated_id.canonical = new_path.to_owned();
            Ok((updated_src, updated_id))
        }

        fn atomic_write(&self, path: &Path, content: &str) -> Result<(), DesktopError> {
            if self.fail_write.load(Ordering::Acquire) {
                return Err(DesktopError::new("WORKSPACE_WRITE_FAILED", "disk full"));
            }
            atomic_workspace_write(path, content)
        }
    }

    fn sample_state(count: usize) -> serde_json::Value {
        let sources: Vec<_> = (0..count)
            .map(|i| {
                json!({
                    "path": format!("C:/docs/{i}.pdf"),
                    "name": format!("{i}.pdf"),
                    "kind": "pdf",
                    "page_count": 1,
                    "signature": format!("sig-{i}"),
                    "size": 12
                })
            })
            .collect();
        let pages: Vec<_> = (0..count)
            .map(|i| json!({ "uid": format!("{i}:0"), "source": i, "index": 0, "rotation": 0 }))
            .collect();
        json!({
            "version": 1,
            "sources": sources,
            "pages": pages,
            "settings": { "filename": "saved", "outputDir": "" },
            "blankIds": []
        })
    }

    #[tokio::test]
    async fn validates_bounds_strips_secrets_and_never_exposes_identities() {
        let temp = tempfile::tempdir().unwrap();
        let hooks = Arc::new(MockHooks::default());
        let store = WorkspaceStore::new(temp.path().to_path_buf(), hooks);

        let mut invalid = sample_state(1);
        invalid["pages"][0]["source"] = json!(4);
        assert!(store
            .save(WorkspaceScope::Workbench, &invalid)
            .await
            .is_err());
        assert!(store
            .save(WorkspaceScope::Workbench, &sample_state(3001))
            .await
            .is_err());

        let mut input = sample_state(1);
        input["settings"]["auth_token"] = json!("secret-token");
        input["thumbnails"] = json!(["data:image/png;base64,secret"]);
        store.save(WorkspaceScope::Workbench, &input).await.unwrap();

        let raw = fs::read_to_string(temp.path().join("workbench.json")).unwrap();
        assert!(!raw.contains("secret"));

        let loaded = store.load(WorkspaceScope::Workbench).await.unwrap();
        let loaded_json = serde_json::to_string(&loaded).unwrap();
        assert!(!loaded_json.contains("mtime_ns"));
        assert!(!loaded_json.contains("sha256"));
    }

    #[tokio::test]
    async fn scale_3000_sources_and_100000_pages_round_trip() {
        let temp = tempfile::tempdir().unwrap();
        let hooks = Arc::new(MockHooks::default());
        let store = WorkspaceStore::new(temp.path().to_path_buf(), hooks);

        let mut sources = Vec::with_capacity(3000);
        let mut pages = Vec::with_capacity(100_000);
        for index in 0..3000usize {
            let page_count = if index < 1000 { 34 } else { 33 };
            sources.push(json!({
                "path": format!("C:/docs/{index}.pdf"),
                "name": format!("{index}.pdf"),
                "kind": "pdf",
                "page_count": page_count,
                "signature": format!("sig-{index}"),
                "size": 12
            }));
            for page in 0..page_count {
                pages.push(json!({
                    "uid": format!("{index}:{page}"),
                    "source": index,
                    "index": page,
                    "rotation": (page % 4) * 90
                }));
            }
        }
        pages.reverse();
        let input = json!({
            "version": 1,
            "sources": sources,
            "pages": pages,
            "settings": { "filename": "scale" }
        });
        store.save(WorkspaceScope::Workbench, &input).await.unwrap();
        let loaded = store.load(WorkspaceScope::Workbench).await.unwrap();
        let state = loaded.state.unwrap();
        assert_eq!(state.sources.len(), 3000);
        assert_eq!(state.pages.len(), 100_000);
        assert_eq!(state.pages[0].uid, "2999:32");
        assert_eq!(state.pages.last().unwrap().uid, "0:0");
        assert_eq!(loaded.sources[0].status, "missing");
        assert_eq!(loaded.sources[1].status, "changed");
        assert_eq!(loaded.sources[2].status, "ready");
    }

    #[tokio::test]
    async fn failed_write_retains_previous_and_surfaces_on_flush() {
        let temp = tempfile::tempdir().unwrap();
        let hooks = Arc::new(MockHooks::default());
        let store = WorkspaceStore::new(temp.path().to_path_buf(), hooks.clone());

        store
            .save(WorkspaceScope::Workbench, &sample_state(1))
            .await
            .unwrap();
        hooks.fail_write.store(true, Ordering::Release);
        let mut changed = sample_state(1);
        changed["pages"][0]["rotation"] = json!(180);
        assert!(store
            .save(WorkspaceScope::Workbench, &changed)
            .await
            .is_err());
        assert!(store.flush().await.is_err());
        assert_eq!(
            store
                .load(WorkspaceScope::Workbench)
                .await
                .unwrap()
                .state
                .unwrap()
                .pages[0]
                .rotation,
            0
        );

        hooks.fail_write.store(false, Ordering::Release);
        store
            .save(WorkspaceScope::Workbench, &changed)
            .await
            .unwrap();
        store.flush().await.unwrap();
        assert_eq!(
            store
                .load(WorkspaceScope::Workbench)
                .await
                .unwrap()
                .state
                .unwrap()
                .pages[0]
                .rotation,
            180
        );
    }

    #[tokio::test]
    async fn selection_generation_recaptures_only_on_native_reselection() {
        let temp = tempfile::tempdir().unwrap();
        let hooks = Arc::new(MockHooks::default());
        hooks.generation.store(1, Ordering::Release);
        let store = WorkspaceStore::new(temp.path().to_path_buf(), hooks.clone());

        let mut input = sample_state(1);
        input["sources"][0]["signature"] = json!("");
        store.save(WorkspaceScope::Scan, &input).await.unwrap();
        assert_eq!(hooks.captures.load(Ordering::Acquire), 1);

        // Ordinary edit reuses captured identity.
        input["settings"]["filename"] = json!("edited");
        store.save(WorkspaceScope::Scan, &input).await.unwrap();
        assert_eq!(hooks.captures.load(Ordering::Acquire), 1);

        // Fresh native selection advances generation -> recaptures once.
        hooks.generation.store(2, Ordering::Release);
        store.save(WorkspaceScope::Scan, &input).await.unwrap();
        assert_eq!(hooks.captures.load(Ordering::Acquire), 2);
    }

    #[tokio::test]
    async fn relocate_rejects_mismatch_without_mutating_saved_path() {
        let temp = tempfile::tempdir().unwrap();
        let hooks = Arc::new(MockHooks::default());
        let store = WorkspaceStore::new(temp.path().to_path_buf(), hooks);
        store
            .save(WorkspaceScope::Workbench, &sample_state(1))
            .await
            .unwrap();
        assert!(store
            .relocate(WorkspaceScope::Workbench, 0, "C:/wrong.pdf")
            .await
            .is_err());
        assert_eq!(
            store
                .load(WorkspaceScope::Workbench)
                .await
                .unwrap()
                .state
                .unwrap()
                .sources[0]
                .path,
            "C:/docs/0.pdf"
        );
        let moved = store
            .relocate(WorkspaceScope::Workbench, 0, "C:/moved.pdf")
            .await
            .unwrap();
        assert_eq!(moved.state.unwrap().sources[0].path, "C:/moved.pdf");
    }
}
