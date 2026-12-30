pub mod input_guard;
pub mod output_guard;
use filekit_core::DesktopError;
pub use input_guard::InputGuard;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    io::{Read, Seek},
    path::{Path, PathBuf},
    sync::Mutex,
};
use url::Url;

pub const MAX_AUTHORIZED_PATHS: usize = 12_000;
pub const MAX_REFERENCE_IMAGE_FILE_SIZE: u64 = 15 * 1024 * 1024;
pub const MAX_INPUT_PDF_FILE_SIZE: u64 = 200 * 1024 * 1024;
// A single scan may contain thousands of JPEG pages. Do not grant this
// allowance to arbitrary batches, rename rules or multi-document operations.
pub const MAX_SCAN_PDF_FILE_SIZE: u64 = 1024 * 1024 * 1024;
pub fn is_scan_source(action: &str, count: usize) -> bool {
    // The scan panel uses pdf_split.validate with scan_source=true. The
    // workbench imports via inspect and must enforce its export limit there.
    count == 1 && matches!(action, "thumbnails" | "segments")
}
pub const MAX_GENERIC_INPUT_FILE_SIZE: u64 = 500 * 1024 * 1024;
pub const MAX_SAVE_FILE_CONTENT_SIZE: usize = 20 * 1024 * 1024;

pub const REFERENCE_IMAGE_EXTENSIONS: &[&str] =
    &["png", "jpg", "jpeg", "bmp", "tiff", "tif", "webp", "gif"];

pub const RESULT_DOCUMENT_EXTENSIONS: &[&str] = &[
    "pdf", "txt", "png", "jpg", "jpeg", "bmp", "tiff", "tif", "webp", "gif", "jpx", "jp2", "j2k",
    "jbig2", "jb2", "pnm", "pam", "pbm", "pgm", "ppm",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathKind {
    File,
    Directory,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileIdentity {
    pub dev: String,
    pub ino: String,
    pub size: String,
    pub mtime_ns: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub canonical: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SavedIdentity {
    pub canonical: String,
    pub dev: String,
    pub ino: String,
    pub size: String,
    pub mtime_ns: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AuthorizedPath {
    pub kind: PathKind,
    pub canonical: String,
    pub identity: FileIdentity,
}

#[derive(Default)]
struct AuthorizerInner {
    paths: HashMap<String, AuthorizedPath>,
    order: VecDeque<String>,
    directories: HashMap<String, AuthorizedPath>,
    selection_generations: HashMap<String, u64>,
    selection_order: VecDeque<String>,
    selection_counter: u64,
}

#[derive(Default)]
pub struct PathAuthorizer {
    inner: Mutex<AuthorizerInner>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileAccessError {
    pub code: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum FileAccessResult<T> {
    Success { ok: bool, value: T },
    Failure { ok: bool, error: FileAccessError },
}

pub fn file_access_ok<T>(value: T) -> FileAccessResult<T> {
    FileAccessResult::Success { ok: true, value }
}

pub fn file_access_err<T>(
    code: &'static str,
    message: impl Into<String>,
    path: Option<String>,
) -> FileAccessResult<T> {
    FileAccessResult::Failure {
        ok: false,
        error: FileAccessError {
            code,
            message: message.into(),
            path,
        },
    }
}

pub use filekit_core::path_utils::{normalize_lexical_path, strip_windows_verbatim_prefix};

pub fn assert_path_string(value: &str, allow_empty: bool) -> Result<(), DesktopError> {
    if value.bytes().any(|byte| byte < 0x20) {
        return Err(DesktopError::new(
            "PATH_NOT_AUTHORIZED",
            "路径必须是绝对路径字符串",
        ));
    }
    if value.is_empty() {
        return if allow_empty {
            Ok(())
        } else {
            Err(DesktopError::new(
                "PATH_NOT_AUTHORIZED",
                "路径必须是绝对路径字符串",
            ))
        };
    }
    if value.trim().is_empty() || !Path::new(value).is_absolute() {
        return Err(DesktopError::new(
            "PATH_NOT_AUTHORIZED",
            "路径必须是绝对路径字符串",
        ));
    }
    Ok(())
}

pub fn grant_key(path: &str) -> String {
    let normalized = strip_windows_verbatim_prefix(&normalize_lexical_path(path).to_string_lossy());
    #[cfg(windows)]
    {
        normalized.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        normalized
    }
}

pub fn same_path(left: &str, right: &str) -> bool {
    grant_key(left) == grant_key(right)
}

pub fn contains_path(root: &str, candidate: &str) -> bool {
    let root_norm = PathBuf::from(grant_key(root));
    let cand_norm = PathBuf::from(grant_key(candidate));
    cand_norm.strip_prefix(&root_norm).is_ok()
}

pub fn canonical_existing_path(path: &Path) -> Result<String, std::io::Error> {
    let canonical = fs::canonicalize(path)?;
    Ok(strip_windows_verbatim_prefix(&canonical.to_string_lossy()))
}

/// Resolve missing descendants through their existing ancestor, never fall back
/// to a lexical path when canonicalization fails for permission or I/O errors.
pub fn canonical_output_path(path: &str) -> Result<String, DesktopError> {
    let mut ancestor = normalize_lexical_path(path);
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    loop {
        match canonical_existing_path(&ancestor) {
            Ok(real) => {
                let mut joined = PathBuf::from(real);
                for segment in suffix.into_iter().rev() {
                    joined.push(segment);
                }
                return Ok(strip_windows_verbatim_prefix(&joined.to_string_lossy()));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // A dangling symlink/junction is not a missing directory we may safely create.
                match fs::symlink_metadata(&ancestor) {
                    Ok(_) => {
                        return Err(DesktopError::new(
                            "PATH_NOT_AUTHORIZED",
                            "路径包含失效的链接",
                        ))
                    }
                    Err(stat_error) if stat_error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(stat_error) => {
                        return Err(DesktopError::new(
                            "PATH_NOT_AUTHORIZED",
                            format!("无法检查路径: {stat_error}"),
                        ))
                    }
                }
                let Some(file_name) = ancestor.file_name().map(std::ffi::OsStr::to_os_string)
                else {
                    return Err(DesktopError::new(
                        "PATH_NOT_AUTHORIZED",
                        format!("无法解析输出路径: {path}"),
                    ));
                };
                let Some(parent) = ancestor.parent().map(Path::to_path_buf) else {
                    return Err(DesktopError::new(
                        "PATH_NOT_AUTHORIZED",
                        format!("无法解析输出路径: {path}"),
                    ));
                };
                if parent == ancestor {
                    return Err(DesktopError::new(
                        "PATH_NOT_AUTHORIZED",
                        format!("无法解析输出路径: {path}"),
                    ));
                }
                suffix.push(file_name);
                ancestor = parent;
            }
            Err(error) => {
                return Err(DesktopError::new(
                    "PATH_NOT_AUTHORIZED",
                    format!("无法解析路径: {error}"),
                ))
            }
        }
    }
}

#[cfg(windows)]
mod win_identity {
    use super::*;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;

    type Handle = *mut c_void;
    const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;
    const FILE_READ_ATTRIBUTES: u32 = 0x0000_0080;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const FILE_SHARE_DELETE: u32 = 0x0000_0004;
    const OPEN_EXISTING: u32 = 3;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;
    const WINDOWS_TO_UNIX_EPOCH_100NS: i128 = 116_444_736_000_000_000;

    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        dw_low_date_time: u32,
        dw_high_date_time: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct ByHandleFileInformation {
        dw_file_attributes: u32,
        ft_creation_time: FileTime,
        ft_last_access_time: FileTime,
        ft_last_write_time: FileTime,
        dw_volume_serial_number: u32,
        n_file_size_high: u32,
        n_file_size_low: u32,
        n_number_of_links: u32,
        n_file_index_high: u32,
        n_file_index_low: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: u32,
            dw_share_mode: u32,
            lp_security_attributes: *const c_void,
            dw_creation_disposition: u32,
            dw_flags_and_attributes: u32,
            h_template_file: Handle,
        ) -> Handle;
        fn GetFileInformationByHandle(
            h_file: Handle,
            lp_file_information: *mut ByHandleFileInformation,
        ) -> i32;
        fn GetFinalPathNameByHandleW(
            h_file: Handle,
            lpsz_file_path: *mut u16,
            cch_file_path: u32,
            dw_flags: u32,
        ) -> u32;
        fn CloseHandle(h_object: Handle) -> i32;
    }

    fn handle_identity(handle: Handle) -> Result<(SavedIdentity, PathKind), std::io::Error> {
        let mut info = ByHandleFileInformation::default();
        if unsafe { GetFileInformationByHandle(handle, &mut info) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let needed = unsafe { GetFinalPathNameByHandleW(handle, std::ptr::null_mut(), 0, 0) };
        if needed == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut buffer = vec![0u16; needed as usize + 1];
        let written = unsafe {
            GetFinalPathNameByHandleW(handle, buffer.as_mut_ptr(), buffer.len() as u32, 0)
        };
        if written == 0 || written as usize >= buffer.len() {
            return Err(std::io::Error::last_os_error());
        }
        let raw_canonical = String::from_utf16_lossy(&buffer[..written as usize]);
        let canonical = strip_windows_verbatim_prefix(&raw_canonical);
        let is_dir = (info.dw_file_attributes & FILE_ATTRIBUTE_DIRECTORY) != 0;
        let kind = if is_dir {
            PathKind::Directory
        } else {
            PathKind::File
        };
        let ino = ((info.n_file_index_high as u64) << 32) | (info.n_file_index_low as u64);
        let size = ((info.n_file_size_high as u64) << 32) | (info.n_file_size_low as u64);
        let ft = ((info.ft_last_write_time.dw_high_date_time as u64) << 32)
            | (info.ft_last_write_time.dw_low_date_time as u64);
        let mtime_ns = ((ft as i128) - WINDOWS_TO_UNIX_EPOCH_100NS) * 100;
        Ok((
            SavedIdentity {
                canonical,
                dev: info.dw_volume_serial_number.to_string(),
                ino: ino.to_string(),
                size: size.to_string(),
                mtime_ns: mtime_ns.to_string(),
                sha256: None,
                signature: None,
            },
            kind,
        ))
    }

    pub fn capture_from_path(path: &Path) -> Result<(SavedIdentity, PathKind), std::io::Error> {
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let result = handle_identity(handle);
        unsafe {
            CloseHandle(handle);
        }
        result
    }

    pub fn capture_from_file(file: &fs::File) -> Result<(SavedIdentity, PathKind), std::io::Error> {
        handle_identity(file.as_raw_handle() as Handle)
    }
}

#[cfg(not(windows))]
mod unix_identity {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    fn metadata_identity(canonical: String, metadata: &fs::Metadata) -> (SavedIdentity, PathKind) {
        let kind = if metadata.is_dir() {
            PathKind::Directory
        } else {
            PathKind::File
        };
        let mtime_ns = (metadata.mtime() as i128) * 1_000_000_000 + (metadata.mtime_nsec() as i128);
        (
            SavedIdentity {
                canonical,
                dev: metadata.dev().to_string(),
                ino: metadata.ino().to_string(),
                size: metadata.size().to_string(),
                mtime_ns: mtime_ns.to_string(),
                sha256: None,
                signature: None,
            },
            kind,
        )
    }

    pub fn capture_from_path(path: &Path) -> Result<(SavedIdentity, PathKind), std::io::Error> {
        let canonical = canonical_existing_path(path)?;
        let metadata = fs::metadata(&canonical)?;
        Ok(metadata_identity(canonical, &metadata))
    }

    pub fn capture_from_file(
        file: &fs::File,
        canonical: &str,
    ) -> Result<(SavedIdentity, PathKind), std::io::Error> {
        let metadata = file.metadata()?;
        Ok(metadata_identity(canonical.to_owned(), &metadata))
    }
}

pub fn capture_any_identity(path: &Path) -> Result<(SavedIdentity, PathKind), std::io::Error> {
    #[cfg(windows)]
    {
        win_identity::capture_from_path(path)
    }
    #[cfg(not(windows))]
    {
        unix_identity::capture_from_path(path)
    }
}

pub fn capture_identity(
    path: &str,
    expected_kind: PathKind,
) -> Result<SavedIdentity, DesktopError> {
    let (identity, kind) = capture_any_identity(Path::new(path)).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            DesktopError::new("PATH_NOT_FOUND", format!("路径不存在: {path}"))
        } else {
            DesktopError::new("PATH_NOT_AUTHORIZED", format!("无法访问路径: {error}"))
        }
    })?;
    if kind != expected_kind {
        return Err(DesktopError::new(
            "PATH_NOT_AUTHORIZED",
            "文件类型已发生变化",
        ));
    }
    Ok(identity)
}

pub fn identities_equal(left: &SavedIdentity, right: &SavedIdentity, kind: PathKind) -> bool {
    same_path(&left.canonical, &right.canonical)
        && left.dev == right.dev
        && left.ino == right.ino
        && (kind == PathKind::Directory
            || (left.size == right.size && left.mtime_ns == right.mtime_ns))
}

pub fn validate_saved_identity(saved: &SavedIdentity) -> Result<(), DesktopError> {
    if saved.canonical.is_empty()
        || !Path::new(&saved.canonical).is_absolute()
        || saved.dev.is_empty()
        || saved.ino.is_empty()
        || saved.size.is_empty()
        || saved.mtime_ns.is_empty()
    {
        return Err(DesktopError::new(
            "PATH_NOT_AUTHORIZED",
            "保存的文件身份无效",
        ));
    }
    Ok(())
}

// Inspect the same object we read or mutate. Looking up the pathname here
// could compare a replacement file with a grant meant for the open handle.
fn open_file_identity(file: &fs::File, path: &str) -> Result<SavedIdentity, DesktopError> {
    #[cfg(windows)]
    let observed = {
        let _ = path;
        win_identity::capture_from_file(file)
    };
    #[cfg(not(windows))]
    let observed =
        unix_identity::capture_from_file(file, &canonical_existing_path(Path::new(path))?);
    let (identity, kind) = observed.map_err(|err| {
        DesktopError::new("PATH_NOT_AUTHORIZED", format!("无法读取文件状态: {err}"))
    })?;
    if kind != PathKind::File {
        return Err(DesktopError::new("INVALID_INPUT", "输入路径不是普通文件"));
    }
    Ok(identity)
}

pub fn capture_document(path: &str, max_bytes: u64) -> Result<SavedIdentity, DesktopError> {
    let canonical = canonical_existing_path(Path::new(path)).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            DesktopError::new("PATH_NOT_FOUND", format!("文件不存在: {path}"))
        } else {
            DesktopError::new("PATH_NOT_AUTHORIZED", format!("无法读取文件: {error}"))
        }
    })?;
    let mut file = fs::File::open(&canonical).map_err(|error| {
        DesktopError::new("PATH_NOT_AUTHORIZED", format!("无法打开文件: {error}"))
    })?;
    capture_open_document(&mut file, path, max_bytes)
}

/// Fingerprint a file from byte zero while the caller retains its handle.
/// Reject both in-place changes and any replacement of the directory entry.
pub fn capture_open_document(
    file: &mut fs::File,
    path: &str,
    max_bytes: u64,
) -> Result<SavedIdentity, DesktopError> {
    let before = open_file_identity(file, path)?;

    let expected_size = before
        .size
        .parse::<u64>()
        .map_err(|_| DesktopError::new("PATH_NOT_AUTHORIZED", "文件大小无效"))?;
    if expected_size > max_bytes {
        return Err(DesktopError::new(
            "PATH_NOT_AUTHORIZED",
            "文件类型或大小超出允许范围",
        ));
    }

    let mut hasher = Sha256::new();
    file.rewind()?;
    let mut buffer = vec![0u8; expected_size.clamp(1, 1024 * 1024) as usize];
    let mut total: u64 = 0;
    loop {
        let bytes_read = file.read(&mut buffer).map_err(|error| {
            DesktopError::new("PATH_NOT_AUTHORIZED", format!("读取文件内容失败: {error}"))
        })?;
        if bytes_read == 0 {
            break;
        }
        total = total.saturating_add(bytes_read as u64);
        if total > expected_size {
            return Err(DesktopError::new(
                "PATH_NOT_AUTHORIZED",
                "文件在读取时发生变化",
            ));
        }
        hasher.update(&buffer[..bytes_read]);
    }

    let after = open_file_identity(file, path)?;
    let final_id = capture_identity(path, PathKind::File)?;
    if !identities_equal(&before, &after, PathKind::File)
        || !identities_equal(&before, &final_id, PathKind::File)
        || total != expected_size
    {
        return Err(DesktopError::new(
            "PATH_NOT_AUTHORIZED",
            "文件在读取时发生变化",
        ));
    }

    let sha256 = hex::encode(hasher.finalize());
    Ok(SavedIdentity {
        sha256: Some(sha256.clone()),
        signature: Some(sha256),
        ..before
    })
}

pub fn verify_identity(
    path: &str,
    saved: &SavedIdentity,
    kind: PathKind,
) -> Result<(), DesktopError> {
    validate_saved_identity(saved)?;
    let current = capture_identity(path, kind)?;
    if !identities_equal(&current, saved, kind) {
        return Err(DesktopError::new(
            "PATH_NOT_AUTHORIZED",
            "文件或目录已发生变化，请重新选择",
        ));
    }
    if kind == PathKind::File {
        if let Some(ref expected_sha) = saved.sha256 {
            let max_bytes = saved
                .size
                .parse::<u64>()
                .map_err(|_| DesktopError::new("PATH_NOT_AUTHORIZED", "保存的文件大小无效"))?;
            let checked = capture_document(path, max_bytes)?;
            if checked.sha256.as_deref() != Some(expected_sha.as_str()) {
                return Err(DesktopError::new(
                    "PATH_NOT_AUTHORIZED",
                    "文件内容已发生变化，请重新选择",
                ));
            }
        }
    }
    Ok(())
}

pub fn relocate_document(
    path: &str,
    saved: &SavedIdentity,
    max_bytes: u64,
) -> Result<SavedIdentity, DesktopError> {
    validate_saved_identity(saved)?;
    let current = capture_document(path, max_bytes)?;
    let Some(ref expected_sha) = saved.sha256 else {
        return Err(DesktopError::new(
            "PATH_NOT_AUTHORIZED",
            "选择的文件内容与原文件不同，无法沿用原来的页序",
        ));
    };
    if current.sha256.as_deref() != Some(expected_sha.as_str()) {
        return Err(DesktopError::new(
            "PATH_NOT_AUTHORIZED",
            "选择的文件内容与原文件不同，无法沿用原来的页序",
        ));
    }
    Ok(current)
}

pub fn validate_input_file(
    path: &str,
    allowed_exts: &[&str],
    max_size: Option<u64>,
) -> Result<(), FileAccessError> {
    let metadata =
        fs::metadata(path).map_err(|error| io_to_file_access_error(&error, Some(path.into())))?;
    if !metadata.is_file() {
        return Err(FileAccessError {
            code: "not_file",
            message: "路径不是文件".into(),
            path: Some(path.into()),
        });
    }
    if let Some(limit) = max_size {
        if metadata.len() > limit {
            return Err(FileAccessError {
                code: "too_large",
                message: "文件超过允许的大小上限".into(),
                path: Some(path.into()),
            });
        }
    }
    if !allowed_exts.is_empty() {
        let ext = Path::new(path)
            .extension()
            .and_then(|value| value.to_str())
            .map(|value| value.to_ascii_lowercase())
            .unwrap_or_default();
        if !allowed_exts.iter().any(|allowed| *allowed == ext) {
            return Err(FileAccessError {
                code: "unsupported_type",
                message: "不支持的文件类型".into(),
                path: Some(path.into()),
            });
        }
    }
    Ok(())
}

pub fn io_to_file_access_error(error: &std::io::Error, path: Option<String>) -> FileAccessError {
    let (code, message) = match error.kind() {
        std::io::ErrorKind::NotFound => ("not_found", "路径不存在".to_owned()),
        std::io::ErrorKind::PermissionDenied => {
            ("permission_denied", "没有权限访问该路径".to_owned())
        }
        _ => ("io_error", format!("文件访问失败: {error}")),
    };
    FileAccessError {
        code,
        message,
        path,
    }
}

pub fn validate_external_url(raw_url: &str) -> Result<String, DesktopError> {
    let parsed = Url::parse(raw_url.trim())
        .map_err(|_| DesktopError::new("INVALID_URL", "外部链接格式无效"))?;
    if parsed.scheme() != "https" {
        return Err(DesktopError::new("INVALID_URL", "仅允许打开 HTTPS 链接"));
    }
    let host = parsed
        .host_str()
        .map(|value| value.to_ascii_lowercase())
        .unwrap_or_default();
    if host != "github.com" && host != "www.github.com" {
        return Err(DesktopError::new("INVALID_URL", "不允许打开该外部链接"));
    }
    Ok(parsed.to_string())
}

impl PathAuthorizer {
    fn remember_locked(inner: &mut AuthorizerInner, path_value: &str, entry: AuthorizedPath) {
        let key = grant_key(path_value);
        if inner.paths.contains_key(&key) {
            inner.order.retain(|existing| existing != &key);
        }
        inner.order.push_back(key.clone());
        inner.paths.insert(key.clone(), entry.clone());
        inner.directories.remove(&key);
        if entry.kind == PathKind::Directory {
            inner.directories.insert(key, entry);
        }
        while inner.paths.len() > MAX_AUTHORIZED_PATHS {
            let Some(oldest) = inner.order.pop_front() else {
                break;
            };
            inner.paths.remove(&oldest);
            inner.directories.remove(&oldest);
        }
    }

    pub fn authorize_path(
        &self,
        path_value: &str,
        native_selection: bool,
    ) -> Result<String, DesktopError> {
        assert_path_string(path_value, false)?;
        let (saved, kind) = capture_any_identity(Path::new(path_value)).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                DesktopError::new("PATH_NOT_FOUND", format!("路径不存在: {path_value}"))
            } else {
                DesktopError::new(
                    "PATH_NOT_AUTHORIZED",
                    format!("仅支持普通文件和目录: {error}"),
                )
            }
        })?;
        let canonical = saved.canonical.clone();
        let entry = AuthorizedPath {
            kind,
            canonical: canonical.clone(),
            identity: FileIdentity {
                dev: saved.dev,
                ino: saved.ino,
                size: saved.size,
                mtime_ns: saved.mtime_ns,
                canonical: None,
            },
        };
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Self::remember_locked(&mut inner, path_value, entry.clone());
        Self::remember_locked(&mut inner, &canonical, entry);
        if native_selection {
            inner.selection_counter += 1;
            let generation = inner.selection_counter;
            for key in [grant_key(path_value), grant_key(&canonical)] {
                if inner.selection_generations.contains_key(&key) {
                    inner.selection_order.retain(|existing| existing != &key);
                }
                inner.selection_order.push_back(key.clone());
                inner.selection_generations.insert(key, generation);
            }
            while inner.selection_generations.len() > MAX_AUTHORIZED_PATHS {
                let Some(oldest) = inner.selection_order.pop_front() else {
                    break;
                };
                inner.selection_generations.remove(&oldest);
            }
        }
        Ok(canonical)
    }

    pub fn authorize_file(&self, path: impl AsRef<Path>) -> Result<PathBuf, DesktopError> {
        let path_str = path.as_ref().to_string_lossy();
        let (_, kind) = capture_any_identity(path.as_ref()).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                DesktopError::new("PATH_NOT_FOUND", format!("路径不存在: {path_str}"))
            } else {
                DesktopError::new("PATH_NOT_AUTHORIZED", format!("无法访问文件: {error}"))
            }
        })?;
        if kind != PathKind::File {
            return Err(DesktopError::new("PATH_NOT_AUTHORIZED", "路径不是文件"));
        }
        let canonical = self.authorize_path(&path_str, true)?;
        Ok(PathBuf::from(canonical))
    }

    pub fn authorize_directory(&self, path: impl AsRef<Path>) -> Result<PathBuf, DesktopError> {
        let path_str = path.as_ref().to_string_lossy();
        let (_, kind) = capture_any_identity(path.as_ref()).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                DesktopError::new("PATH_NOT_FOUND", format!("路径不存在: {path_str}"))
            } else {
                DesktopError::new("PATH_NOT_AUTHORIZED", format!("无法访问目录: {error}"))
            }
        })?;
        if kind != PathKind::Directory {
            return Err(DesktopError::new("PATH_NOT_AUTHORIZED", "路径不是目录"));
        }
        let canonical = self.authorize_path(&path_str, true)?;
        Ok(PathBuf::from(canonical))
    }

    pub fn grant_saved(&self, path_value: &str, saved: &SavedIdentity, kind: PathKind) {
        let entry = AuthorizedPath {
            kind,
            canonical: saved.canonical.clone(),
            identity: FileIdentity {
                dev: saved.dev.clone(),
                ino: saved.ino.clone(),
                size: saved.size.clone(),
                mtime_ns: saved.mtime_ns.clone(),
                canonical: None,
            },
        };
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Self::remember_locked(&mut inner, path_value, entry.clone());
        Self::remember_locked(&mut inner, &saved.canonical, entry);
    }

    pub fn selection_generation(&self, path_value: &str) -> Option<u64> {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner
            .selection_generations
            .get(&grant_key(path_value))
            .copied()
    }

    pub fn clear(&self) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.paths.clear();
        inner.order.clear();
        inner.directories.clear();
        inner.selection_generations.clear();
        inner.selection_order.clear();
    }

    fn authorization_candidates(&self, path_value: &str) -> Vec<AuthorizedPath> {
        let key = grant_key(path_value);
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut candidates = Vec::new();
        let direct = inner.paths.get(&key);
        if let Some(entry) = direct {
            candidates.push(entry.clone());
        }
        for (root_key, entry) in &inner.directories {
            let is_same = direct.is_some_and(|d| same_path(&d.canonical, &entry.canonical));
            if !is_same && contains_path(root_key, &key) {
                candidates.push(entry.clone());
            }
        }
        candidates
    }

    pub fn is_authorized_path(&self, path_value: &str) -> bool {
        if assert_path_string(path_value, false).is_err() {
            return false;
        }
        let candidates = self.authorization_candidates(path_value);
        // Zero filesystem I/O for unselected paths (including unselected UNC paths).
        if candidates.is_empty() {
            return false;
        }
        let Ok(actual) = canonical_output_path(path_value) else {
            return false;
        };
        for entry in candidates {
            match entry.kind {
                PathKind::Directory => {
                    if contains_path(&entry.canonical, &actual) {
                        return true;
                    }
                }
                PathKind::File => {
                    if same_path(&entry.canonical, &actual) {
                        if let Ok((live, PathKind::File)) = capture_any_identity(Path::new(&actual))
                        {
                            if live.dev == entry.identity.dev && live.ino == entry.identity.ino {
                                return true;
                            }
                        }
                    }
                }
            }
        }
        false
    }

    pub fn validated_reference_image_path(
        &self,
        path_value: &str,
    ) -> Result<String, FileAccessError> {
        if path_value.is_empty() || assert_path_string(path_value, false).is_err() {
            return Err(FileAccessError {
                code: "invalid_argument",
                message: "文件路径不能为空".into(),
                path: Some(path_value.into()),
            });
        }
        if !self.is_authorized_path(path_value) {
            return Err(FileAccessError {
                code: "unauthorized",
                message: "路径尚未授权".into(),
                path: Some(path_value.into()),
            });
        }
        let canonical = canonical_existing_path(Path::new(path_value))
            .map_err(|error| io_to_file_access_error(&error, Some(path_value.into())))?;
        validate_input_file(
            &canonical,
            REFERENCE_IMAGE_EXTENSIONS,
            Some(MAX_REFERENCE_IMAGE_FILE_SIZE),
        )?;
        Ok(canonical)
    }

    pub fn validated_document_path(
        &self,
        path_value: &str,
        text_only: bool,
    ) -> Result<String, DesktopError> {
        assert_path_string(path_value, false)?;
        if !self.is_authorized_path(path_value) {
            return Err(DesktopError::new(
                "PATH_NOT_AUTHORIZED",
                "文件未授权或已发生变化，请重新选择",
            ));
        }
        let canonical = canonical_existing_path(Path::new(path_value)).map_err(|error| {
            DesktopError::new("PATH_NOT_FOUND", format!("无法访问文件: {error}"))
        })?;
        let exts: &[&str] = if text_only {
            &["txt"]
        } else {
            RESULT_DOCUMENT_EXTENSIONS
        };
        validate_input_file(&canonical, exts, None)
            .map_err(|error| DesktopError::new("PATH_NOT_AUTHORIZED", error.message))?;
        if !self.is_authorized_path(&canonical) {
            return Err(DesktopError::new(
                "PATH_NOT_AUTHORIZED",
                "文件已发生变化，请重新选择",
            ));
        }
        Ok(canonical)
    }

    pub fn validate_engine_param_paths(
        &self,
        method: &str,
        params: &serde_json::Value,
    ) -> Result<serde_json::Value, DesktopError> {
        let Some(object) = params.as_object() else {
            return Err(DesktopError::new("INVALID_PARAMS", "参数必须是对象"));
        };
        // Strip private keys starting with '_' so renderer can never forge identities or resume metadata.
        let mut checked = serde_json::Map::new();
        for (key, value) in object {
            if !key.starts_with('_') {
                checked.insert(key.clone(), value.clone());
            }
        }

        #[derive(Clone, Copy)]
        enum InputKind {
            Pdf,
            Reference,
            GenericFile,
        }

        let mut inputs: Vec<(String, InputKind)> = Vec::new();
        let mut outputs: Vec<String> = Vec::new();

        let mut collect_input = |value: Option<&serde_json::Value>,
                                 kind: InputKind,
                                 optional: bool|
         -> Result<(), DesktopError> {
            let Some(value) = value else {
                if optional {
                    return Ok(());
                }
                return Err(DesktopError::new(
                    "PATH_NOT_AUTHORIZED",
                    "路径必须是绝对路径字符串",
                ));
            };
            let Some(text) = value.as_str() else {
                return Err(DesktopError::new(
                    "PATH_NOT_AUTHORIZED",
                    "路径必须是绝对路径字符串",
                ));
            };
            assert_path_string(text, optional)?;
            if !text.is_empty() {
                inputs.push((text.to_owned(), kind));
            }
            Ok(())
        };

        let mut collect_batch = |value: Option<&serde_json::Value>,
                                 kind: InputKind,
                                 max_len: usize,
                                 require_non_empty: bool|
         -> Result<(), DesktopError> {
            let Some(array) = value.and_then(serde_json::Value::as_array) else {
                return Err(DesktopError::new(
                    "PATH_NOT_AUTHORIZED",
                    "文件列表必须是一维数组，最多 5000 个文件",
                ));
            };
            if (require_non_empty && array.is_empty()) || array.len() > max_len {
                return Err(DesktopError::new(
                    "PATH_NOT_AUTHORIZED",
                    if max_len == 3000 {
                        "请选择 1–3000 个文件"
                    } else {
                        "文件列表必须是一维数组，最多 5000 个文件"
                    },
                ));
            }
            for item in array {
                collect_input(Some(item), kind, false)?;
            }
            Ok(())
        };

        let mut collect_output = |value: Option<&serde_json::Value>| -> Result<(), DesktopError> {
            let Some(value) = value else {
                return Ok(());
            };
            let Some(text) = value.as_str() else {
                return Err(DesktopError::new(
                    "PATH_NOT_AUTHORIZED",
                    "路径必须是绝对路径字符串",
                ));
            };
            assert_path_string(text, true)?;
            if !text.is_empty() {
                outputs.push(text.to_owned());
            }
            Ok(())
        };

        if matches!(method, "rename.preview" | "rename.execute") {
            collect_batch(checked.get("files"), InputKind::GenericFile, 5000, false)?;
            collect_output(checked.get("output_dir"))?;
        } else if method == "pdf_tools.run" {
            collect_batch(checked.get("files"), InputKind::Reference, 3000, true)?;
            let Some(options) = checked
                .get("options")
                .and_then(serde_json::Value::as_object)
            else {
                return Err(DesktopError::new(
                    "PATH_NOT_AUTHORIZED",
                    "PDF 选项必须是对象",
                ));
            };
            collect_output(options.get("output_dir"))?;
        } else if method.starts_with("pdf_split.") {
            if matches!(method, "pdf_split.preview_many" | "pdf_split.execute_async") {
                collect_batch(checked.get("pdf_paths"), InputKind::Pdf, 5000, false)?;
            } else {
                collect_input(checked.get("pdf_path"), InputKind::Pdf, false)?;
            }
            if let Some(config_value) = checked.get("config") {
                let Some(config) = config_value.as_object() else {
                    return Err(DesktopError::new(
                        "PATH_NOT_AUTHORIZED",
                        "PDF 配置必须是对象",
                    ));
                };
                collect_output(config.get("output_dir"))?;
            }
        } else if method.starts_with("scan_split.") {
            if method != "scan_split.preview_reference" {
                collect_input(checked.get("pdf_path"), InputKind::Pdf, false)?;
            }
            collect_input(
                checked.get("reference_image_path"),
                InputKind::Reference,
                method != "scan_split.preview_reference",
            )?;
            collect_output(checked.get("output_dir"))?;
        }

        let mut output_identities = serde_json::Map::new();
        for path_value in outputs {
            if !self.is_authorized_path(&path_value) {
                return Err(DesktopError::new(
                    "PATH_NOT_AUTHORIZED",
                    format!("Unauthorized path: {path_value}"),
                ));
            }
            let canonical = canonical_output_path(&path_value)?;
            let mut ancestor = PathBuf::from(&canonical);
            while !ancestor.exists() {
                let Some(parent) = ancestor.parent() else {
                    break;
                };
                if parent == ancestor {
                    break;
                }
                ancestor = parent.to_path_buf();
            }
            let ancestor_str = strip_windows_verbatim_prefix(&ancestor.to_string_lossy());
            if !self.is_authorized_path(&ancestor_str) {
                return Err(DesktopError::new("PATH_NOT_AUTHORIZED", "输出目录尚未授权"));
            }
            let saved = capture_identity(&ancestor_str, PathKind::Directory)?;
            output_identities.insert(
                ancestor_str,
                serde_json::to_value(saved).unwrap_or(serde_json::Value::Null),
            );
        }

        let mut input_identities = serde_json::Map::new();
        let mut seen_inputs = HashSet::new();
        let scan_input = method.starts_with("scan_split.")
            || (method == "pdf_split.validate"
                && checked.get("scan_source").and_then(|v| v.as_bool()) == Some(true))
            || (method == "pdf_tools.run"
                && is_scan_source(
                    checked
                        .get("action")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default(),
                    checked
                        .get("files")
                        .and_then(|v| v.as_array())
                        .map_or(0, Vec::len),
                ));
        let pdf_limit = if scan_input {
            MAX_SCAN_PDF_FILE_SIZE
        } else {
            MAX_INPUT_PDF_FILE_SIZE
        };
        for (path_value, kind) in inputs {
            if !seen_inputs.insert(path_value.clone()) {
                continue;
            }
            if !self.is_authorized_path(&path_value) {
                return Err(DesktopError::new(
                    "PATH_NOT_AUTHORIZED",
                    format!("Unauthorized path: {path_value}"),
                ));
            }
            let canonical = canonical_existing_path(Path::new(&path_value)).map_err(|error| {
                DesktopError::new("PATH_NOT_FOUND", format!("无法访问文件: {error}"))
            })?;
            let ext = Path::new(&path_value)
                .extension()
                .and_then(|v| v.to_str())
                .map(|v| v.to_ascii_lowercase())
                .unwrap_or_default();
            let is_image = matches!(kind, InputKind::Reference)
                && REFERENCE_IMAGE_EXTENSIONS
                    .iter()
                    .any(|allowed| *allowed == ext);
            let (allowed_exts, max_size): (&[&str], u64) = match kind {
                InputKind::GenericFile => (&[], MAX_GENERIC_INPUT_FILE_SIZE),
                InputKind::Pdf => (&["pdf"], pdf_limit),
                InputKind::Reference if is_image => {
                    (REFERENCE_IMAGE_EXTENSIONS, MAX_REFERENCE_IMAGE_FILE_SIZE)
                }
                InputKind::Reference => (&["pdf"], pdf_limit),
            };
            validate_input_file(&path_value, allowed_exts, Some(max_size))
                .map_err(|error| DesktopError::new("PATH_NOT_AUTHORIZED", error.message))?;

            let identity = capture_identity(&path_value, PathKind::File)?;
            // Recheck authorization after stat so a concurrent replacement cannot become trusted.
            if !self.is_authorized_path(&path_value) {
                return Err(DesktopError::new(
                    "PATH_NOT_AUTHORIZED",
                    format!("文件已发生变化，请重新选择: {path_value}"),
                ));
            }
            let identity_allowed =
                self.authorization_candidates(&path_value)
                    .into_iter()
                    .any(|entry| match entry.kind {
                        PathKind::Directory => contains_path(&entry.canonical, &canonical),
                        PathKind::File => {
                            same_path(&entry.canonical, &canonical)
                                && identity.dev == entry.identity.dev
                                && identity.ino == entry.identity.ino
                        }
                    });
            if !identity_allowed {
                return Err(DesktopError::new(
                    "PATH_NOT_AUTHORIZED",
                    format!("文件已发生变化，请重新选择: {path_value}"),
                ));
            }
            input_identities.insert(
                path_value,
                serde_json::to_value(FileIdentity {
                    dev: identity.dev,
                    ino: identity.ino,
                    size: identity.size,
                    mtime_ns: identity.mtime_ns,
                    canonical: Some(canonical),
                })
                .unwrap_or(serde_json::Value::Null),
            );
        }

        checked.insert(
            "_input_identities".into(),
            serde_json::Value::Object(input_identities),
        );
        checked.insert(
            "_output_identities".into(),
            serde_json::Value::Object(output_identities),
        );
        Ok(serde_json::Value::Object(checked))
    }

    /// Transfer only verified in-place rename / undo file grants within the same directory.
    pub fn transfer_rename_grants(
        &self,
        method: &str,
        checked: &serde_json::Value,
        result: &serde_json::Value,
    ) {
        let key = if method == "rename.execute" {
            "operations"
        } else if method == "rename.undo" {
            "restored"
        } else {
            return;
        };
        let Some(operations) = result.get(key).and_then(serde_json::Value::as_array) else {
            return;
        };

        for operation in operations {
            if method == "rename.execute"
                && (operation
                    .get("success")
                    .and_then(serde_json::Value::as_bool)
                    != Some(true)
                    || operation
                        .get("operation_type")
                        .and_then(serde_json::Value::as_str)
                        != Some("overwrite"))
            {
                continue;
            }
            if method == "rename.undo"
                && operation
                    .get("operation")
                    .and_then(serde_json::Value::as_str)
                    == Some("copy")
            {
                continue;
            }
            let from = if method == "rename.execute" {
                operation
                    .get("original_path")
                    .and_then(serde_json::Value::as_str)
            } else {
                operation.get("from").and_then(serde_json::Value::as_str)
            };
            let to = if method == "rename.execute" {
                operation
                    .get("new_path")
                    .and_then(serde_json::Value::as_str)
            } else {
                operation.get("to").and_then(serde_json::Value::as_str)
            };
            let (Some(from), Some(to)) = (from, to) else {
                continue;
            };
            let from_dir = normalize_lexical_path(from)
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            let to_dir = normalize_lexical_path(to)
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            if from_dir.is_empty() || !same_path(&from_dir, &to_dir) {
                continue;
            }

            let expected_identity: Option<FileIdentity> = if method == "rename.execute" {
                checked
                    .get("_input_identities")
                    .and_then(|map| map.get(from))
                    .and_then(|value| serde_json::from_value::<FileIdentity>(value.clone()).ok())
            } else {
                let inner = self
                    .inner
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                inner
                    .paths
                    .get(&grant_key(from))
                    .filter(|entry| entry.kind == PathKind::File)
                    .map(|entry| FileIdentity {
                        dev: entry.identity.dev.clone(),
                        ino: entry.identity.ino.clone(),
                        size: entry.identity.size.clone(),
                        mtime_ns: entry.identity.mtime_ns.clone(),
                        canonical: Some(entry.canonical.clone()),
                    })
            };

            let Some(expected) = expected_identity else {
                continue;
            };

            let Ok(live) = capture_identity(to, PathKind::File) else {
                continue;
            };
            if let Some(ref expected_canonical) = expected.canonical {
                let expected_dir = Path::new(expected_canonical)
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let live_dir = Path::new(&live.canonical)
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if expected_dir.is_empty() || !same_path(&expected_dir, &live_dir) {
                    continue;
                }
            }
            if live.dev != expected.dev
                || live.ino != expected.ino
                || live.size != expected.size
                || live.mtime_ns != expected.mtime_ns
            {
                continue;
            }
            self.grant_saved(to, &live, PathKind::File);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn capture_identity_and_input_guard_round_trip() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("cross-check.pdf");
        fs::write(&file, b"%PDF-1.4\nhello identity\n").unwrap();
        let path_str = file.to_string_lossy().into_owned();
        let rust_id = capture_identity(&path_str, PathKind::File).unwrap();
        assert!(!rust_id.dev.is_empty());
        assert!(!rust_id.ino.is_empty());
        assert_eq!(rust_id.size, "24");
        let mut map = HashMap::new();
        map.insert(
            path_str.clone(),
            FileIdentity {
                dev: rust_id.dev,
                ino: rust_id.ino,
                size: rust_id.size,
                mtime_ns: rust_id.mtime_ns,
                canonical: Some(rust_id.canonical),
            },
        );
        let guard = InputGuard::enforced(map);
        let bytes = guard.read_input_bytes(&path_str, 1024).unwrap();
        assert_eq!(bytes, b"%PDF-1.4\nhello identity\n");
    }

    #[test]
    fn file_fingerprint_rewinds_and_rejects_a_different_object_of_the_same_size() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("核对.txt");
        let other = temp.path().join("another.txt");
        fs::write(&file, b"same").unwrap();
        fs::write(&other, b"same").unwrap();
        let mut held = fs::File::open(&file).unwrap();
        let path = file.to_str().unwrap();
        let first = capture_open_document(&mut held, path, 4).unwrap();
        assert_eq!(first, capture_open_document(&mut held, path, 4).unwrap());
        assert_eq!(first.sha256, Some(hex::encode(Sha256::digest(b"same"))));
        assert!(capture_open_document(&mut held, path, 3).is_err());
        assert!(capture_open_document(&mut held, other.to_str().unwrap(), 4).is_err());
    }

    #[test]
    fn empty_file_can_be_fingerprinted_with_a_zero_byte_budget() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("empty.txt");
        fs::write(&file, b"").unwrap();
        let result = capture_document(file.to_str().unwrap(), 0).unwrap();
        assert_eq!(result.size, "0");
        assert_eq!(result.sha256, Some(hex::encode(Sha256::digest(b""))));
    }

    #[test]
    fn unselected_unc_paths_are_rejected_without_io() {
        let auth = PathAuthorizer::default();
        assert!(!auth.is_authorized_path(r"\\unselected.invalid\share\private.pdf"));
    }

    #[test]
    fn large_scan_permission_is_scoped_to_one_source_and_still_requires_a_grant() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("large.pdf");
        let file = fs::File::create(&path).unwrap();
        file.set_len(MAX_INPUT_PDF_FILE_SIZE + 1).unwrap();
        drop(file);
        let auth = PathAuthorizer::default();
        let scan = json!({"pdf_path":path,"scan_source":true});
        assert!(auth
            .validate_engine_param_paths("pdf_split.validate", &scan)
            .is_err());
        auth.authorize_file(&path).unwrap();
        assert!(auth
            .validate_engine_param_paths("pdf_split.validate", &scan)
            .is_ok());
        assert!(auth
            .validate_engine_param_paths("pdf_split.validate", &json!({"pdf_path":path}))
            .is_err());
        assert!(auth
            .validate_engine_param_paths("scan_split.scan_only", &scan)
            .is_ok());
        for action in ["thumbnails", "segments"] {
            let single = json!({"action":action, "files":[path],"options":{}});
            assert!(auth
                .validate_engine_param_paths("pdf_tools.run", &single)
                .is_ok());
        }
        for action in ["inspect", "assemble"] {
            let single = json!({"action":action, "files":[path],"options":{}});
            assert!(auth
                .validate_engine_param_paths("pdf_tools.run", &single)
                .is_err());
        }
        assert!(!is_scan_source("thumbnails", 2));
    }

    #[test]
    fn file_replacement_invalidates_grant() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("selected.pdf");
        fs::write(&file, b"original").unwrap();
        let auth = PathAuthorizer::default();
        auth.authorize_file(&file).unwrap();
        assert!(auth.is_authorized_path(&file.to_string_lossy()));

        fs::rename(&file, temp.path().join("selected.pdf.old")).unwrap();
        fs::write(&file, b"replacement").unwrap();
        assert!(!auth.is_authorized_path(&file.to_string_lossy()));
        assert!(auth
            .validate_engine_param_paths("pdf_split.validate", &json!({"pdf_path": file}))
            .is_err());
    }

    #[test]
    fn strips_forged_private_metadata_and_injects_verified_identities() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("doc.pdf");
        fs::write(&file, b"%PDF").unwrap();
        let auth = PathAuthorizer::default();
        auth.authorize_file(&file).unwrap();

        let checked = auth
            .validate_engine_param_paths(
                "pdf_split.execute_async",
                &json!({
                    "pdf_paths": [file],
                    "config": {},
                    "_input_identities": { "forged": { "ino": "0" } },
                    "_resume_task_id": "forged"
                }),
            )
            .unwrap();
        assert!(checked.get("_resume_task_id").is_none());
        assert!(checked["_input_identities"].get("forged").is_none());
        assert!(
            checked["_input_identities"][file.to_string_lossy().as_ref()]["canonical"]
                .as_str()
                .is_some()
        );
    }

    #[test]
    fn rename_grant_transfer_only_transfers_verified_same_dir_overwrite() {
        let temp = tempfile::tempdir().unwrap();
        let before = temp.path().join("before.txt");
        let after = temp.path().join("after.txt");
        let unrelated = temp.path().join("unrelated.txt");
        fs::write(&before, b"selected content").unwrap();
        fs::write(&unrelated, b"other").unwrap();

        let auth = PathAuthorizer::default();
        auth.authorize_file(&before).unwrap();

        let checked = auth
            .validate_engine_param_paths(
                "rename.execute",
                &json!({"files": [before], "rules": [], "save_method": "overwrite"}),
            )
            .unwrap();
        fs::rename(&before, &after).unwrap();

        auth.transfer_rename_grants(
            "rename.execute",
            &checked,
            &json!({
                "operations": [
                    { "success": true, "original_path": before, "new_path": after, "operation_type": "overwrite" },
                    { "success": true, "original_path": before, "new_path": unrelated, "operation_type": "overwrite" }
                ]
            }),
        );
        assert!(auth.is_authorized_path(&after.to_string_lossy()));
        assert!(!auth.is_authorized_path(&unrelated.to_string_lossy()));

        // Undo transfers grant back to original path.
        fs::rename(&after, &before).unwrap();
        auth.transfer_rename_grants(
            "rename.undo",
            &json!({}),
            &json!({ "restored": [{ "from": after, "to": before }] }),
        );
        assert!(auth.is_authorized_path(&before.to_string_lossy()));
    }

    #[test]
    fn restored_document_and_directory_verification_rules() {
        let temp = tempfile::tempdir().unwrap();
        let a = temp.path().join("a.pdf");
        let b = temp.path().join("b.pdf");
        fs::write(&a, b"first content").unwrap();
        let saved = capture_document(&a.to_string_lossy(), 1024).unwrap();
        verify_identity(&a.to_string_lossy(), &saved, PathKind::File).unwrap();

        fs::copy(&a, &b).unwrap();
        let relocated = relocate_document(&b.to_string_lossy(), &saved, 1024).unwrap();
        assert_eq!(relocated.sha256, saved.sha256);

        fs::write(&a, b"changed content").unwrap();
        assert!(verify_identity(&a.to_string_lossy(), &saved, PathKind::File).is_err());
        assert!(relocate_document(&a.to_string_lossy(), &saved, 1024).is_err());

        // Output directory tolerates added child files, rejects replaced directory.
        let out = temp.path().join("out");
        fs::create_dir(&out).unwrap();
        let saved_dir = capture_identity(&out.to_string_lossy(), PathKind::Directory).unwrap();
        fs::write(out.join("result.pdf"), b"%PDF").unwrap();
        verify_identity(&out.to_string_lossy(), &saved_dir, PathKind::Directory).unwrap();

        fs::rename(&out, temp.path().join("old")).unwrap();
        fs::create_dir(&out).unwrap();
        assert!(verify_identity(&out.to_string_lossy(), &saved_dir, PathKind::Directory).is_err());
    }

    #[test]
    fn external_url_validation_allows_only_https_github() {
        assert!(validate_external_url("https://github.com/LuneInk/file-toolbox").is_ok());
        assert!(
            validate_external_url("https://www.github.com/LuneInk/file-toolbox/releases").is_ok()
        );
        assert!(validate_external_url("http://github.com/LuneInk/file-toolbox").is_err());
        assert!(validate_external_url("https://evil.example/file-toolbox").is_err());
        assert!(validate_external_url("file:///C:/Windows/win.ini").is_err());
    }

    #[test]
    fn workbench_accepts_3000_inputs_and_rejects_3001() {
        let temp = tempfile::tempdir().unwrap();
        let pdf = temp.path().join("selected.pdf");
        fs::write(&pdf, b"%PDF").unwrap();
        let auth = PathAuthorizer::default();
        auth.authorize_file(&pdf).unwrap();
        let pdf_str = pdf.to_string_lossy().into_owned();
        let ok_files = vec![pdf_str.clone(); 3000];
        let checked = auth
            .validate_engine_param_paths(
                "pdf_tools.run",
                &json!({"action": "inspect", "files": ok_files, "options": {}}),
            )
            .unwrap();
        assert_eq!(checked["files"].as_array().unwrap().len(), 3000);

        let too_many = vec![pdf_str; 3001];
        assert!(auth
            .validate_engine_param_paths(
                "pdf_tools.run",
                &json!({"action": "inspect", "files": too_many, "options": {}}),
            )
            .is_err());
    }

    #[test]
    fn document_open_allows_extracted_image_formats_and_rejects_executables() {
        let temp = tempfile::tempdir().unwrap();
        let auth = PathAuthorizer::default();
        auth.authorize_directory(temp.path()).unwrap();
        for ext in [
            "pdf", "txt", "jpx", "jp2", "jbig2", "jb2", "pnm", "pam", "pbm", "pgm", "ppm",
        ] {
            let file = temp.path().join(format!("out.{ext}"));
            fs::write(&file, b"fixture").unwrap();
            assert!(auth
                .validated_document_path(&file.to_string_lossy(), false)
                .is_ok());
        }
        let exe = temp.path().join("bad.exe");
        fs::write(&exe, b"exe").unwrap();
        assert!(auth
            .validated_document_path(&exe.to_string_lossy(), false)
            .is_err());
    }

    #[cfg(windows)]
    #[test]
    fn nonexistent_output_under_escaping_junction_is_denied_ordinary_child_allowed() {
        let temp = tempfile::tempdir().unwrap();
        let selected = temp.path().join("selected");
        let private_dir = temp.path().join("private");
        fs::create_dir(&selected).unwrap();
        fs::create_dir(&private_dir).unwrap();
        let junction = selected.join("escape");

        let status = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &junction.to_string_lossy(),
                &private_dir.to_string_lossy(),
            ])
            .status()
            .expect("failed to create Windows junction");
        assert!(status.success(), "mklink /J failed");

        let auth = PathAuthorizer::default();
        auth.authorize_directory(&selected).unwrap();
        assert!(auth.is_authorized_path(&selected.join("new").join("child").to_string_lossy()));
        assert!(!auth.is_authorized_path(&junction.join("new").to_string_lossy()));
    }
}
