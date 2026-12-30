use flate2::read::DeflateDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub const MAGIC: &[u8; 8] = b"FKPORT01";
pub const TRAILER_LEN: u64 = 56;
pub const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
pub const MAX_FILES: usize = 512;
pub const MAX_TOTAL_RAW_BYTES: u64 = 1024 * 1024 * 1024;

pub const CUSTOM_CACHE_SUBDIR: &str = "filekit-portable-cache";
pub const OWNER_MARKER: &str = ".filekit-portable-runtime.json";
pub const OWNER_APP_ID: &str = "com.filetoolbox.filekit.portable";
pub const OWNER_SCHEMA_VERSION: u32 = 1;
const STAGING_PREFIX: &str = ".filekit-staging-";
const STAGING_MARKER: &str = ".filekit-staging.marker";
const STALE_TEMP_AGE: Duration = Duration::from_secs(60);

const UNTRUSTED_EXECUTABLE_EXTS: &[&str] = &[
    ".dll", ".exe", ".ocx", ".cpl", ".scr", ".drv", ".sys", ".com", ".bat", ".cmd", ".msi", ".ps1",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleFile {
    pub path: String,
    pub raw_size: u64,
    pub compressed_size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleManifest {
    pub version: String,
    pub entry: String,
    pub bundle_sha256: String,
    pub files: Vec<BundleFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeOwnerRecord {
    pub app_id: String,
    pub schema_version: u32,
    pub version: String,
    pub entry: String,
    pub bundle_sha256: String,
    pub dir_name: String,
    pub files: Vec<BundleFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct StagingOwnerRecord {
    app_id: String,
    schema_version: u32,
    version: String,
    entry: String,
    bundle_sha256: String,
    dir_name: String,
    files: Vec<BundleFile>,
}

#[derive(Debug, Clone)]
pub struct BundleHeader {
    pub payload_offset: u64,
    pub data_offset: u64,
    pub manifest: BundleManifest,
}

#[derive(Debug, Clone)]
pub struct PreparedRuntime {
    pub runtime_dir: PathBuf,
    pub entry_exe: PathBuf,
    pub manifest: BundleManifest,
    pub extracted: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum RuntimeDirStatus {
    Valid,
    NeedsRepair,
    Unsafe(String),
}

pub fn strip_windows_verbatim_prefix(raw: &str) -> String {
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        raw.to_owned()
    }
}

pub fn compute_bundle_sha256(version: &str, entry: &str, files: &[BundleFile]) -> String {
    let mut sorted: Vec<&BundleFile> = files.iter().collect();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));
    let mut hasher = Sha256::new();
    hasher.update(version.as_bytes());
    hasher.update(b"\0");
    hasher.update(entry.as_bytes());
    hasher.update(b"\n");
    for file in sorted {
        hasher.update(file.path.as_bytes());
        hasher.update(b"\0");
        hasher.update(file.raw_size.to_string().as_bytes());
        hasher.update(b"\0");
        hasher.update(file.sha256.to_ascii_lowercase().as_bytes());
        hasher.update(b"\n");
    }
    hex::encode(hasher.finalize())
}

pub fn validate_relative_path(raw: &str) -> Result<PathBuf, String> {
    if raw.is_empty()
        || raw.len() > 240
        || raw.starts_with('/')
        || raw.ends_with('/')
        || raw.contains('\\')
        || raw.contains(':')
        || raw.contains('\0')
        || raw.chars().any(|c| (c as u32) < 0x20)
    {
        return Err(format!("便携包清单包含非法路径: {raw}"));
    }
    let mut out = PathBuf::new();
    for segment in raw.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(format!("便携包清单包含非法路径片段: {raw}"));
        }
        out.push(segment);
    }
    let lower = raw.to_ascii_lowercase();
    if lower == OWNER_MARKER || lower == STAGING_MARKER || lower == ".ready" {
        return Err("便携包清单不能覆盖内部状态标记".to_owned());
    }
    Ok(out)
}

fn is_valid_hex_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn validate_version(version: &str) -> Result<(), String> {
    if version.is_empty()
        || version.len() > 32
        || !version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return Err(format!("便携包版本号格式无效: {version}"));
    }
    Ok(())
}

fn validate_runtime_dir_name(name: &str) -> Option<(&str, &str)> {
    let (ver, hash12) = name.rsplit_once('-')?;
    validate_version(ver).ok()?;
    if hash12.len() == 12
        && hash12
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        Some((ver, hash12))
    } else {
        None
    }
}

fn is_untrusted_executable_path(rel_lower: &str) -> bool {
    UNTRUSTED_EXECUTABLE_EXTS
        .iter()
        .any(|ext| rel_lower.ends_with(ext))
}

pub fn read_bundle_header(file: &mut File) -> Result<BundleHeader, String> {
    let file_len = file
        .metadata()
        .map_err(|e| format!("无法读取便携包文件信息: {e}"))?
        .len();
    if file_len < TRAILER_LEN {
        return Err("便携包文件不完整（缺少结尾校验区），请重新下载。".to_owned());
    }
    file.seek(SeekFrom::End(-(TRAILER_LEN as i64)))
        .map_err(|e| format!("定位便携包校验区失败: {e}"))?;
    let mut trailer = [0u8; TRAILER_LEN as usize];
    file.read_exact(&mut trailer)
        .map_err(|e| format!("读取便携包校验区失败: {e}"))?;
    if &trailer[0..8] != MAGIC {
        return Err("未检测到 FileKit 便携包数据，文件可能已损坏或未完成打包。".to_owned());
    }
    let payload_offset = u64::from_le_bytes(trailer[8..16].try_into().unwrap());
    let payload_len = u64::from_le_bytes(trailer[16..24].try_into().unwrap());
    let expected_manifest_hash = &trailer[24..56];

    let payload_end = payload_offset
        .checked_add(payload_len)
        .ok_or_else(|| "便携包数据偏移溢出，文件可能已损坏。".to_owned())?;
    if payload_end != file_len - TRAILER_LEN || payload_len < 4 {
        return Err("便携包数据长度校验失败，文件可能已截断或被篡改。".to_owned());
    }

    file.seek(SeekFrom::Start(payload_offset))
        .map_err(|e| format!("定位便携包清单失败: {e}"))?;
    let mut len_buf = [0u8; 4];
    file.read_exact(&mut len_buf)
        .map_err(|e| format!("读取便携包清单长度失败: {e}"))?;
    let manifest_len = u32::from_le_bytes(len_buf) as u64;
    if manifest_len == 0 || manifest_len > MAX_MANIFEST_BYTES || 4 + manifest_len > payload_len {
        return Err("便携包清单大小无效，文件可能已损坏。".to_owned());
    }

    let mut manifest_bytes = vec![0u8; manifest_len as usize];
    file.read_exact(&mut manifest_bytes)
        .map_err(|e| format!("读取便携包清单失败: {e}"))?;
    let actual_manifest_hash = Sha256::digest(&manifest_bytes);
    if actual_manifest_hash.as_slice() != expected_manifest_hash {
        return Err("便携包清单 SHA-256 校验失败，文件可能已损坏。".to_owned());
    }

    let manifest: BundleManifest =
        serde_json::from_slice(&manifest_bytes).map_err(|e| format!("解析便携包清单失败: {e}"))?;
    validate_version(&manifest.version)?;
    validate_relative_path(&manifest.entry)?;
    if manifest.files.is_empty() || manifest.files.len() > MAX_FILES {
        return Err("便携包文件数量异常。".to_owned());
    }
    if !is_valid_hex_sha256(&manifest.bundle_sha256) {
        return Err("便携包总校验摘要格式无效。".to_owned());
    }

    let mut seen = BTreeSet::new();
    let mut total_compressed = 0u64;
    let mut total_raw = 0u64;
    for entry in &manifest.files {
        validate_relative_path(&entry.path)?;
        if !seen.insert(entry.path.to_ascii_lowercase()) {
            return Err(format!("便携包清单存在重复文件项: {}", entry.path));
        }
        if !is_valid_hex_sha256(&entry.sha256) {
            return Err(format!("便携包文件校验摘要无效: {}", entry.path));
        }
        total_compressed = total_compressed
            .checked_add(entry.compressed_size)
            .ok_or_else(|| "便携包压缩体积溢出。".to_owned())?;
        total_raw = total_raw
            .checked_add(entry.raw_size)
            .ok_or_else(|| "便携包解压体积溢出。".to_owned())?;
    }
    if total_raw > MAX_TOTAL_RAW_BYTES {
        return Err("便携包声明的解压体积超过安全上限。".to_owned());
    }
    if !seen.contains(&manifest.entry.to_ascii_lowercase()) {
        return Err("便携包清单缺少主程序入口。".to_owned());
    }
    if 4 + manifest_len + total_compressed != payload_len {
        return Err("便携包数据段总长度与清单不匹配，文件可能已损坏。".to_owned());
    }
    let expected_bundle =
        compute_bundle_sha256(&manifest.version, &manifest.entry, &manifest.files);
    if expected_bundle != manifest.bundle_sha256 {
        return Err("便携包完整性指纹不匹配，文件可能已被篡改。".to_owned());
    }

    Ok(BundleHeader {
        payload_offset,
        data_offset: payload_offset + 4 + manifest_len,
        manifest,
    })
}

/// Resolve the base directory for portable runtimes.
/// When `FILEKIT_PORTABLE_CACHE_DIR` is explicitly provided, always isolate into a
/// dedicated program-owned subdirectory (`filekit-portable-cache`) so shared user
/// folders are never scanned or mutated.
pub fn resolve_custom_cache_dir(raw: &Path) -> PathBuf {
    if raw
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case(CUSTOM_CACHE_SUBDIR))
    {
        raw.to_path_buf()
    } else {
        raw.join(CUSTOM_CACHE_SUBDIR)
    }
}

pub fn default_cache_base_dir() -> PathBuf {
    if let Ok(explicit) = std::env::var("FILEKIT_PORTABLE_CACHE_DIR") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return resolve_custom_cache_dir(Path::new(trimmed));
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let trimmed = local.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed)
                .join("FileToolbox")
                .join("portable-runtime");
        }
    }
    std::env::temp_dir()
        .join("FileToolbox")
        .join("portable-runtime")
}

pub fn runtime_dir_name(manifest: &BundleManifest) -> String {
    format!("{}-{}", manifest.version, &manifest.bundle_sha256[..12])
}

pub fn build_owner_record(manifest: &BundleManifest) -> RuntimeOwnerRecord {
    RuntimeOwnerRecord {
        app_id: OWNER_APP_ID.to_owned(),
        schema_version: OWNER_SCHEMA_VERSION,
        version: manifest.version.clone(),
        entry: manifest.entry.clone(),
        bundle_sha256: manifest.bundle_sha256.clone(),
        dir_name: runtime_dir_name(manifest),
        files: manifest.files.clone(),
    }
}

fn is_reparse_or_symlink(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return true;
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
                if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                    return true;
                }
            }
            false
        }
        Err(_) => false,
    }
}

fn has_symlink_in_relative_path(root: &Path, rel: &Path) -> bool {
    let mut cursor = root.to_path_buf();
    for comp in rel.components() {
        cursor.push(comp);
        if cursor.exists() && is_reparse_or_symlink(&cursor) {
            return true;
        }
    }
    false
}

fn sha256_file(path: &Path) -> io::Result<(u64, String)> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let read = file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        total += read as u64;
        hasher.update(&buf[..read]);
    }
    Ok((total, hex::encode(hasher.finalize())))
}

fn read_owner_record(dir: &Path) -> Option<RuntimeOwnerRecord> {
    let marker_path = dir.join(OWNER_MARKER);
    if is_reparse_or_symlink(&marker_path) {
        return None;
    }
    let meta = fs::symlink_metadata(&marker_path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_MANIFEST_BYTES {
        return None;
    }
    let raw = fs::read(&marker_path).ok()?;
    let record: RuntimeOwnerRecord = serde_json::from_slice(&raw).ok()?;
    if record.app_id != OWNER_APP_ID || record.schema_version != OWNER_SCHEMA_VERSION {
        return None;
    }
    validate_version(&record.version).ok()?;
    validate_relative_path(&record.entry).ok()?;
    if record.files.is_empty() || record.files.len() > MAX_FILES {
        return None;
    }
    if !is_valid_hex_sha256(&record.bundle_sha256) {
        return None;
    }
    let mut seen = BTreeSet::new();
    for file in &record.files {
        validate_relative_path(&file.path).ok()?;
        if !seen.insert(file.path.to_ascii_lowercase()) || !is_valid_hex_sha256(&file.sha256) {
            return None;
        }
    }
    if !seen.contains(&record.entry.to_ascii_lowercase()) {
        return None;
    }
    let expected_sha = compute_bundle_sha256(&record.version, &record.entry, &record.files);
    if expected_sha != record.bundle_sha256 {
        return None;
    }
    let expected_dir = format!("{}-{}", record.version, &record.bundle_sha256[..12]);
    if record.dir_name != expected_dir {
        return None;
    }
    Some(record)
}

fn walk_tree_no_symlinks(
    root: &Path,
    current: &Path,
    files_out: &mut BTreeSet<String>,
    dirs_out: &mut BTreeSet<String>,
) -> Result<(), String> {
    let entries = fs::read_dir(current).map_err(|e| format!("读取运行缓存目录失败: {e}"))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("枚举运行缓存目录失败: {e}"))?;
        let path = entry.path();
        if is_reparse_or_symlink(&path) {
            return Err("运行缓存目录包含符号链接或重解析点".to_owned());
        }
        let meta = fs::symlink_metadata(&path).map_err(|e| format!("读取缓存文件属性失败: {e}"))?;
        let rel = path
            .strip_prefix(root)
            .map_err(|e| format!("计算缓存相对路径失败: {e}"))?;
        let normalized = rel
            .to_string_lossy()
            .replace('\\', "/")
            .to_ascii_lowercase();
        if meta.is_dir() {
            dirs_out.insert(normalized);
            walk_tree_no_symlinks(root, &path, files_out, dirs_out)?;
        } else if meta.is_file() {
            files_out.insert(normalized);
        } else {
            return Err("运行缓存目录包含未知文件类型".to_owned());
        }
    }
    Ok(())
}

fn inspect_runtime_dir(dir: &Path, manifest: &BundleManifest) -> RuntimeDirStatus {
    if !dir.exists() {
        return RuntimeDirStatus::NeedsRepair;
    }
    if is_reparse_or_symlink(dir) {
        return RuntimeDirStatus::Unsafe(
            "运行缓存目录是符号链接或目录联接，已拒绝使用。".to_owned(),
        );
    }
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return RuntimeDirStatus::Unsafe("无法读取运行缓存目录属性。".to_owned());
    };
    if !meta.is_dir() {
        return RuntimeDirStatus::Unsafe("运行缓存目标路径不是目录，已保留原文件。".to_owned());
    }

    let expected_files: BTreeSet<String> = manifest
        .files
        .iter()
        .map(|f| f.path.to_ascii_lowercase())
        .collect();

    // Scan existing entries to detect symlinks or untrusted extra executables/DLLs
    // without deleting non-program user files.
    let mut actual_files = BTreeSet::new();
    let mut actual_dirs = BTreeSet::new();
    if let Err(err) = walk_tree_no_symlinks(dir, dir, &mut actual_files, &mut actual_dirs) {
        return RuntimeDirStatus::Unsafe(format!("{err}，已保留原目录并中止启动。"));
    }
    for rel in &actual_files {
        if rel == OWNER_MARKER || expected_files.contains(rel) {
            continue;
        }
        if is_untrusted_executable_path(rel) {
            return RuntimeDirStatus::Unsafe(format!(
                "运行缓存目录存在非清单可执行文件 ({rel})，为防止 DLL 劫持已中止启动并保留原文件。"
            ));
        }
    }

    let expected_record = build_owner_record(manifest);
    let owner_ok = read_owner_record(dir).is_some_and(|rec| rec == expected_record);
    if !owner_ok {
        return RuntimeDirStatus::NeedsRepair;
    }

    for entry in &manifest.files {
        let Ok(rel) = validate_relative_path(&entry.path) else {
            return RuntimeDirStatus::Unsafe("便携包清单包含非法路径。".to_owned());
        };
        if has_symlink_in_relative_path(dir, &rel) {
            return RuntimeDirStatus::Unsafe(format!(
                "运行缓存文件路径包含符号链接 ({})，已拒绝使用。",
                entry.path
            ));
        }
        let path = dir.join(&rel);
        let Ok(fmeta) = fs::symlink_metadata(&path) else {
            return RuntimeDirStatus::NeedsRepair;
        };
        if !fmeta.is_file() || fmeta.len() != entry.raw_size {
            return RuntimeDirStatus::NeedsRepair;
        }
        let Ok((size, digest)) = sha256_file(&path) else {
            return RuntimeDirStatus::NeedsRepair;
        };
        if size != entry.raw_size || digest != entry.sha256 {
            return RuntimeDirStatus::NeedsRepair;
        }
    }

    RuntimeDirStatus::Valid
}

pub fn verify_extracted_dir(dir: &Path, manifest: &BundleManifest) -> bool {
    inspect_runtime_dir(dir, manifest) == RuntimeDirStatus::Valid
}

fn build_staging_record(dir_name: &str, manifest: &BundleManifest) -> StagingOwnerRecord {
    StagingOwnerRecord {
        app_id: OWNER_APP_ID.to_owned(),
        schema_version: OWNER_SCHEMA_VERSION,
        version: manifest.version.clone(),
        entry: manifest.entry.clone(),
        bundle_sha256: manifest.bundle_sha256.clone(),
        dir_name: dir_name.to_owned(),
        files: manifest.files.clone(),
    }
}

fn read_staging_record(dir: &Path, expected_dir_name: &str) -> Option<StagingOwnerRecord> {
    let marker_path = dir.join(STAGING_MARKER);
    if is_reparse_or_symlink(&marker_path) {
        return None;
    }
    let meta = fs::symlink_metadata(&marker_path).ok()?;
    if !meta.is_file() || meta.len() > MAX_MANIFEST_BYTES {
        return None;
    }
    let bytes = fs::read(&marker_path).ok()?;
    let record: StagingOwnerRecord = serde_json::from_slice(&bytes).ok()?;
    if record.app_id != OWNER_APP_ID
        || record.schema_version != OWNER_SCHEMA_VERSION
        || record.dir_name != expected_dir_name
        || validate_version(&record.version).is_err()
        || validate_relative_path(&record.entry).is_err()
        || !is_valid_hex_sha256(&record.bundle_sha256)
        || record.files.is_empty()
        || record.files.len() > MAX_FILES
    {
        return None;
    }
    let mut seen = BTreeSet::new();
    for file in &record.files {
        validate_relative_path(&file.path).ok()?;
        if !is_valid_hex_sha256(&file.sha256) || !seen.insert(file.path.to_ascii_lowercase()) {
            return None;
        }
    }
    let expected_sha = compute_bundle_sha256(&record.version, &record.entry, &record.files);
    if expected_sha != record.bundle_sha256 {
        return None;
    }
    if !record
        .files
        .iter()
        .any(|f| f.path.eq_ignore_ascii_case(&record.entry))
    {
        return None;
    }
    Some(record)
}

fn extract_into_dir(
    exe_file: &mut File,
    header: &BundleHeader,
    staging_dir: &Path,
) -> Result<(), String> {
    let staging_name = staging_dir
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "临时解压目录名称无效".to_owned())?;
    let staging_bytes = serde_json::to_vec(&build_staging_record(staging_name, &header.manifest))
        .map_err(|e| format!("序列化临时解压归属清单失败: {e}"))?;
    fs::write(staging_dir.join(STAGING_MARKER), staging_bytes)
        .map_err(|e| format!("写入临时解压归属标记失败: {e}"))?;

    exe_file
        .seek(SeekFrom::Start(header.data_offset))
        .map_err(|e| format!("定位便携包压缩数据失败: {e}"))?;
    let mut buf = [0u8; 64 * 1024];
    for entry in &header.manifest.files {
        let rel = validate_relative_path(&entry.path)?;
        let dst_path = staging_dir.join(rel);
        if let Some(parent) = dst_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("创建运行缓存子目录失败 ({}): {e}", entry.path))?;
        }
        let limited = Read::by_ref(exe_file).take(entry.compressed_size);
        let mut decoder = DeflateDecoder::new(limited);
        let mut out = File::create(&dst_path)
            .map_err(|e| format!("写入运行缓存文件失败 ({}): {e}", entry.path))?;
        let mut hasher = Sha256::new();
        let mut written = 0u64;
        loop {
            let read = decoder
                .read(&mut buf)
                .map_err(|e| format!("解压便携包文件失败 ({}): {e}", entry.path))?;
            if read == 0 {
                break;
            }
            written += read as u64;
            if written > entry.raw_size {
                return Err(format!("便携包解压体积超出声明 ({})", entry.path));
            }
            out.write_all(&buf[..read])
                .map_err(|e| format!("写入便携包解压数据失败 ({}): {e}", entry.path))?;
            hasher.update(&buf[..read]);
        }
        // Drain any remaining bytes in the bounded slice to keep stream alignment exact.
        let mut limited = decoder.into_inner();
        let remaining = io::copy(&mut limited, &mut io::sink())
            .map_err(|e| format!("校验便携包流边界失败 ({}): {e}", entry.path))?;
        if remaining != 0 {
            return Err(format!("便携包压缩流存在未消耗字节 ({})", entry.path));
        }
        out.flush()
            .map_err(|e| format!("刷新运行缓存文件失败 ({}): {e}", entry.path))?;
        drop(out);

        let actual_sha = hex::encode(hasher.finalize());
        if written != entry.raw_size || actual_sha != entry.sha256 {
            return Err(format!(
                "便携包文件完整性校验失败 ({})，请重新下载。",
                entry.path
            ));
        }
    }

    let owner_bytes = serde_json::to_vec(&build_owner_record(&header.manifest))
        .map_err(|e| format!("序列化运行缓存归属清单失败: {e}"))?;
    fs::write(staging_dir.join(OWNER_MARKER), owner_bytes)
        .map_err(|e| format!("写入运行缓存归属清单失败: {e}"))?;
    Ok(())
}

fn replace_file_atomic(src: &Path, dst: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        extern "system" {
            fn MoveFileExW(src: *const u16, dst: *const u16, flags: u32) -> i32;
        }
        const MOVEFILE_REPLACE_EXISTING: u32 = 0x0000_0001;
        const MOVEFILE_WRITE_THROUGH: u32 = 0x0000_0008;
        let src_w: Vec<u16> = src
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let dst_w: Vec<u16> = dst
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: both null-terminated UTF-16 slices outlive the Win32 call.
        let ok = unsafe {
            MoveFileExW(
                src_w.as_ptr(),
                dst_w.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok != 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(not(windows))]
    {
        fs::rename(src, dst)
    }
}

/// Repair an existing runtime directory strictly per manifest file, preserving any
/// non-program files that may exist alongside the runtime.
fn repair_runtime_in_place(
    staging_dir: &Path,
    target_dir: &Path,
    manifest: &BundleManifest,
) -> Result<(), String> {
    for entry in &manifest.files {
        let rel = validate_relative_path(&entry.path)?;
        if has_symlink_in_relative_path(target_dir, &rel) {
            return Err(format!(
                "运行缓存路径包含符号链接 ({})，已保留原目录并中止恢复。",
                entry.path
            ));
        }
        let dst = target_dir.join(&rel);
        let intact = fs::symlink_metadata(&dst)
            .ok()
            .filter(|m| m.is_file() && m.len() == entry.raw_size)
            .and_then(|_| sha256_file(&dst).ok())
            .is_some_and(|(sz, sha)| sz == entry.raw_size && sha == entry.sha256);
        if intact {
            continue;
        }
        if dst.exists() && !dst.is_file() {
            return Err(format!(
                "运行缓存路径被非文件占用 ({})，已保留原内容并中止恢复。",
                entry.path
            ));
        }
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("创建运行缓存子目录失败 ({}): {e}", entry.path))?;
        }
        let src = staging_dir.join(&rel);
        replace_file_atomic(&src, &dst).map_err(|e| {
            format!(
                "恢复运行缓存文件 ({}) 失败，文件可能正被占用，请先关闭已打开的 FileKit 窗口后重试。({e})",
                entry.path
            )
        })?;
    }
    replace_file_atomic(
        &staging_dir.join(OWNER_MARKER),
        &target_dir.join(OWNER_MARKER),
    )
    .map_err(|e| format!("更新运行缓存归属清单失败: {e}"))?;
    Ok(())
}

/// Returns `true` ONLY if `path` exists as a regular non-symlink file and can be
/// opened exclusively with `DELETE` access (meaning no process is executing or locking it).
fn is_existing_file_unlocked_for_delete(path: &Path) -> bool {
    if is_reparse_or_symlink(path) {
        return false;
    }
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const DELETE: u32 = 0x0001_0000;
        fs::OpenOptions::new()
            .access_mode(DELETE)
            .share_mode(0)
            .open(path)
            .is_ok()
    }
    #[cfg(not(windows))]
    {
        true
    }
}

fn is_older_than(path: &Path, age: Duration) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    let Ok(modified) = meta.modified() else {
        return false;
    };
    SystemTime::now()
        .duration_since(modified)
        .map(|elapsed| elapsed >= age)
        .unwrap_or(false)
}

fn expected_ancestor_dirs(files: &[BundleFile]) -> BTreeSet<String> {
    let mut dirs = BTreeSet::new();
    for file in files {
        let lower = file.path.to_ascii_lowercase();
        let mut cursor = lower.as_str();
        while let Some((parent, _)) = cursor.rsplit_once('/') {
            if !parent.is_empty() {
                dirs.insert(parent.to_owned());
            }
            cursor = parent;
        }
    }
    dirs
}

fn is_verified_owned_stale_cache(
    dir: &Path,
    name_str: &str,
    expected_entry: &str,
) -> Option<RuntimeOwnerRecord> {
    if is_reparse_or_symlink(dir) {
        return None;
    }
    validate_runtime_dir_name(name_str)?;
    let record = read_owner_record(dir)?;
    if record.dir_name != name_str || !record.entry.eq_ignore_ascii_case(expected_entry) {
        return None;
    }
    let entry_rel = validate_relative_path(&record.entry).ok()?;
    let candidate_exe = dir.join(&entry_rel);
    let entry_spec = record
        .files
        .iter()
        .find(|f| f.path.eq_ignore_ascii_case(&record.entry))?;
    // Entry executable must actually exist, match the recorded digest, and be unlocked.
    if !is_existing_file_unlocked_for_delete(&candidate_exe) {
        return None;
    }
    let (exe_size, exe_sha) = sha256_file(&candidate_exe).ok()?;
    if exe_size != entry_spec.raw_size || exe_sha != entry_spec.sha256 {
        return None;
    }

    // Walk the candidate directory and refuse deletion if ANY symlink, foreign file,
    // or foreign subdirectory exists.
    let mut actual_files = BTreeSet::new();
    let mut actual_dirs = BTreeSet::new();
    if walk_tree_no_symlinks(dir, dir, &mut actual_files, &mut actual_dirs).is_err() {
        return None;
    }
    let owned_files: BTreeMap<String, &BundleFile> = record
        .files
        .iter()
        .map(|f| (f.path.to_ascii_lowercase(), f))
        .collect();
    for rel in &actual_files {
        if rel == OWNER_MARKER {
            continue;
        }
        let spec = owned_files.get(rel)?;
        let rel_path = validate_relative_path(&spec.path).ok()?;
        let file_path = dir.join(rel_path);
        if !is_existing_file_unlocked_for_delete(&file_path) {
            return None;
        }
        let (sz, sha) = sha256_file(&file_path).ok()?;
        if sz != spec.raw_size || sha != spec.sha256 {
            return None;
        }
    }
    let owned_dirs = expected_ancestor_dirs(&record.files);
    if actual_dirs.is_subset(&owned_dirs) {
        Some(record)
    } else {
        None
    }
}

/// Remove ONLY files explicitly proven owned by `files` (plus requested internal markers),
/// never following symlinks or deleting unlisted/unowned files. Ancestor directories and
/// `dir` itself are removed strictly via non-recursive `fs::remove_dir`, which succeeds
/// only when empty so any unknown/unowned content is preserved in place.
fn remove_owned_files_and_empty_dirs(
    dir: &Path,
    files: &[BundleFile],
    remove_owner_marker: bool,
    remove_staging_marker: bool,
    require_exact_sha: bool,
) {
    if is_reparse_or_symlink(dir) {
        return;
    }
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return;
    };
    if !meta.is_dir() {
        return;
    }

    let mut any_owned_remaining = false;
    for spec in files {
        let Ok(rel) = validate_relative_path(&spec.path) else {
            continue;
        };
        if has_symlink_in_relative_path(dir, &rel) {
            any_owned_remaining = true;
            continue;
        }
        let path = dir.join(&rel);
        let Ok(fmeta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !fmeta.is_file() || is_reparse_or_symlink(&path) {
            any_owned_remaining = true;
            continue;
        }
        if !is_existing_file_unlocked_for_delete(&path) {
            any_owned_remaining = true;
            continue;
        }
        let verified_owned = if require_exact_sha || fmeta.len() == spec.raw_size {
            sha256_file(&path)
                .ok()
                .is_some_and(|(sz, sha)| sz == spec.raw_size && sha == spec.sha256)
        } else {
            fmeta.len() < spec.raw_size
        };
        if !verified_owned {
            any_owned_remaining = true;
            continue;
        }
        if fs::remove_file(&path).is_err() {
            any_owned_remaining = true;
        }
    }

    if remove_owner_marker {
        let owner_path = dir.join(OWNER_MARKER);
        if is_existing_file_unlocked_for_delete(&owner_path) {
            let _ = fs::remove_file(&owner_path);
        }
    }

    let mut owned_dirs: Vec<String> = expected_ancestor_dirs(files).into_iter().collect();
    owned_dirs.sort_by(|a, b| {
        b.matches('/')
            .count()
            .cmp(&a.matches('/').count())
            .then_with(|| b.len().cmp(&a.len()))
    });
    for rel_dir in &owned_dirs {
        let Ok(rel_path) = validate_relative_path(rel_dir) else {
            continue;
        };
        if has_symlink_in_relative_path(dir, &rel_path) {
            continue;
        }
        let sub = dir.join(&rel_path);
        if !is_reparse_or_symlink(&sub) {
            let _ = fs::remove_dir(&sub);
        }
    }

    if remove_staging_marker && !any_owned_remaining {
        let marker_path = dir.join(STAGING_MARKER);
        if is_existing_file_unlocked_for_delete(&marker_path) {
            let _ = fs::remove_file(&marker_path);
        }
    }

    let _ = fs::remove_dir(dir);
}

/// Safely clean up a stale `.filekit-staging-*` directory without ever deleting
/// unlisted or unowned files:
/// - With a verified JSON `StagingOwnerRecord`, remove only manifest-owned files
///   and empty owned subdirectories; preserve any foreign file in place.
/// - With a legacy plain-text `.filekit-staging.marker` (no file list), remove
///   the marker and directory ONLY if no other entries exist inside.
fn cleanup_stale_staging_dir(dir: &Path, name_str: &str) {
    if !name_str.starts_with(STAGING_PREFIX)
        || is_reparse_or_symlink(dir)
        || !is_older_than(dir, STALE_TEMP_AGE)
    {
        return;
    }

    if let Some(record) = read_staging_record(dir, name_str) {
        #[cfg(windows)]
        let _staging_lock = match ProcessMutex::try_acquire(&format!(
            "Local\\FileKitPortableRuntime_{}",
            &record.bundle_sha256[..12]
        )) {
            Some(lock) => lock,
            None => return,
        };
        remove_owned_files_and_empty_dirs(dir, &record.files, true, true, false);
        return;
    }

    // Legacy plain-text marker contains no file allowlist, so never delete unknown files.
    let marker = dir.join(STAGING_MARKER);
    if is_reparse_or_symlink(&marker) {
        return;
    }
    let Ok(marker_text) = fs::read_to_string(&marker) else {
        return;
    };
    if marker_text.trim() != OWNER_APP_ID {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut only_marker = true;
    for entry in entries {
        let Ok(entry) = entry else {
            return;
        };
        if !entry
            .file_name()
            .to_string_lossy()
            .eq_ignore_ascii_case(STAGING_MARKER)
        {
            only_marker = false;
            break;
        }
    }
    if only_marker
        && is_existing_file_unlocked_for_delete(&marker)
        && fs::remove_file(&marker).is_ok()
    {
        let _ = fs::remove_dir(dir);
    }
}

pub fn prune_stale_caches(base_dir: &Path, keep_name: &str, entry_rel: &str) {
    if is_reparse_or_symlink(base_dir) {
        return;
    }
    let Ok(entries) = fs::read_dir(base_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str == keep_name || is_reparse_or_symlink(&path) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_dir() {
            continue;
        }
        if name_str.starts_with(STAGING_PREFIX) {
            cleanup_stale_staging_dir(&path, &name_str);
            continue;
        }
        let Some((_, hash12)) = validate_runtime_dir_name(&name_str) else {
            continue;
        };
        #[cfg(windows)]
        let _candidate_lock =
            match ProcessMutex::try_acquire(&format!("Local\\FileKitPortableRuntime_{hash12}")) {
                Some(lock) => lock,
                None => continue,
            };
        if let Some(record) = is_verified_owned_stale_cache(&path, &name_str, entry_rel) {
            remove_owned_files_and_empty_dirs(&path, &record.files, true, false, true);
        }
    }
}

#[cfg(windows)]
struct ProcessMutex {
    handle: *mut std::ffi::c_void,
}

#[cfg(windows)]
impl ProcessMutex {
    fn acquire_with_timeout(name: &str, timeout_ms: u32) -> Result<Option<Self>, String> {
        #[link(name = "kernel32")]
        extern "system" {
            fn CreateMutexW(
                attrs: *mut std::ffi::c_void,
                initial_owner: i32,
                name: *const u16,
            ) -> *mut std::ffi::c_void;
            fn WaitForSingleObject(handle: *mut std::ffi::c_void, ms: u32) -> u32;
            fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
        }
        const WAIT_OBJECT_0: u32 = 0;
        const WAIT_ABANDONED: u32 = 0x0000_0080;
        const WAIT_TIMEOUT: u32 = 0x0000_0102;

        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is null-terminated UTF-16 and outlives `CreateMutexW`.
        let handle = unsafe { CreateMutexW(std::ptr::null_mut(), 0, wide.as_ptr()) };
        if handle.is_null() {
            return Err("无法创建便携运行缓存互斥锁。".to_owned());
        }
        // SAFETY: `handle` is a valid Win32 mutex handle created above.
        let wait = unsafe { WaitForSingleObject(handle, timeout_ms) };
        if wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED {
            Ok(Some(Self { handle }))
        } else if wait == WAIT_TIMEOUT {
            unsafe {
                CloseHandle(handle);
            }
            Ok(None)
        } else {
            unsafe {
                CloseHandle(handle);
            }
            Err("等待便携运行缓存初始化超时或失败。".to_owned())
        }
    }

    fn acquire(name: &str) -> Result<Self, String> {
        const INFINITE: u32 = 0xFFFF_FFFF;
        Self::acquire_with_timeout(name, INFINITE)?
            .ok_or_else(|| "等待便携运行缓存初始化超时。".to_owned())
    }

    fn try_acquire(name: &str) -> Option<Self> {
        Self::acquire_with_timeout(name, 0).ok().flatten()
    }
}

#[cfg(windows)]
impl Drop for ProcessMutex {
    fn drop(&mut self) {
        #[link(name = "kernel32")]
        extern "system" {
            fn ReleaseMutex(handle: *mut std::ffi::c_void) -> i32;
            fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
        }
        // SAFETY: `self.handle` was acquired in `acquire_with_timeout` and is released once on drop.
        unsafe {
            ReleaseMutex(self.handle);
            CloseHandle(self.handle);
        }
    }
}

pub fn prepare_runtime(exe_path: &Path, base_dir: &Path) -> Result<PreparedRuntime, String> {
    let mut exe_file =
        File::open(exe_path).map_err(|e| format!("无法打开便携版可执行文件: {e}"))?;
    let header = read_bundle_header(&mut exe_file)?;

    if let Some(parent) = base_dir.parent() {
        if parent.exists() && is_reparse_or_symlink(parent) {
            return Err("拒绝使用符号链接作为运行缓存上级目录。".to_owned());
        }
    }
    fs::create_dir_all(base_dir).map_err(|e| {
        format!(
            "无法创建便携运行缓存目录 ({}): {e}",
            strip_windows_verbatim_prefix(&base_dir.to_string_lossy())
        )
    })?;
    if is_reparse_or_symlink(base_dir) {
        return Err("拒绝使用符号链接作为运行缓存目录。".to_owned());
    }

    let dir_name = runtime_dir_name(&header.manifest);
    let target_dir = base_dir.join(&dir_name);
    let entry_rel = validate_relative_path(&header.manifest.entry)?;
    let entry_exe = target_dir.join(entry_rel);

    #[cfg(windows)]
    let _guard = ProcessMutex::acquire(&format!(
        "Local\\FileKitPortableRuntime_{}",
        &header.manifest.bundle_sha256[..12]
    ))?;

    match inspect_runtime_dir(&target_dir, &header.manifest) {
        RuntimeDirStatus::Valid => {
            prune_stale_caches(base_dir, &dir_name, &header.manifest.entry);
            return Ok(PreparedRuntime {
                runtime_dir: target_dir,
                entry_exe,
                manifest: header.manifest,
                extracted: false,
            });
        }
        RuntimeDirStatus::Unsafe(msg) => return Err(msg),
        RuntimeDirStatus::NeedsRepair => {}
    }

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let staging_dir = base_dir.join(format!("{STAGING_PREFIX}{pid}-{nonce}"));
    fs::create_dir_all(&staging_dir)
        .map_err(|e| format!("无法创建临时解压目录（请检查磁盘剩余空间）: {e}"))?;

    if let Err(err) = extract_into_dir(&mut exe_file, &header, &staging_dir) {
        remove_owned_files_and_empty_dirs(&staging_dir, &header.manifest.files, true, true, false);
        return Err(err);
    }

    if !target_dir.exists() {
        let _ = fs::remove_file(staging_dir.join(STAGING_MARKER));
        if let Err(err) = fs::rename(&staging_dir, &target_dir) {
            remove_owned_files_and_empty_dirs(
                &staging_dir,
                &header.manifest.files,
                true,
                true,
                false,
            );
            return Err(format!("提交便携运行缓存失败: {err}"));
        }
    } else {
        let repair = repair_runtime_in_place(&staging_dir, &target_dir, &header.manifest);
        remove_owned_files_and_empty_dirs(&staging_dir, &header.manifest.files, true, true, false);
        repair?;
    }

    prune_stale_caches(base_dir, &dir_name, &header.manifest.entry);

    Ok(PreparedRuntime {
        runtime_dir: target_dir,
        entry_exe,
        manifest: header.manifest,
        extracted: true,
    })
}

/// Build a single-file portable executable by appending a verified FKPORT01 payload
/// to `launcher_bytes`. Used by integration tests and available as a reference packer.
pub fn build_portable_bundle(
    launcher_bytes: &[u8],
    version: &str,
    entry: &str,
    files: &[(&str, &[u8])],
) -> Result<Vec<u8>, String> {
    use flate2::{write::DeflateEncoder, Compression};

    validate_version(version)?;
    validate_relative_path(entry)?;
    let mut entries = Vec::with_capacity(files.len());
    let mut compressed_chunks = Vec::with_capacity(files.len());
    for (rel_path, raw) in files {
        validate_relative_path(rel_path)?;
        let sha256 = hex::encode(Sha256::digest(raw));
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::best());
        encoder
            .write_all(raw)
            .map_err(|e| format!("压缩失败 ({rel_path}): {e}"))?;
        let compressed = encoder
            .finish()
            .map_err(|e| format!("完成压缩失败 ({rel_path}): {e}"))?;
        entries.push(BundleFile {
            path: (*rel_path).to_owned(),
            raw_size: raw.len() as u64,
            compressed_size: compressed.len() as u64,
            sha256,
        });
        compressed_chunks.push(compressed);
    }
    let bundle_sha256 = compute_bundle_sha256(version, entry, &entries);
    let manifest = BundleManifest {
        version: version.to_owned(),
        entry: entry.to_owned(),
        bundle_sha256,
        files: entries,
    };
    let manifest_bytes =
        serde_json::to_vec(&manifest).map_err(|e| format!("序列化清单失败: {e}"))?;
    let manifest_hash = Sha256::digest(&manifest_bytes);

    let payload_offset = launcher_bytes.len() as u64;
    let data_bytes_len: u64 = compressed_chunks.iter().map(|c| c.len() as u64).sum();
    let payload_len = 4u64 + manifest_bytes.len() as u64 + data_bytes_len;

    let mut out =
        Vec::with_capacity(launcher_bytes.len() + payload_len as usize + TRAILER_LEN as usize);
    out.extend_from_slice(launcher_bytes);
    out.extend_from_slice(&(manifest_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&manifest_bytes);
    for chunk in compressed_chunks {
        out.extend_from_slice(&chunk);
    }
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&payload_offset.to_le_bytes());
    out.extend_from_slice(&payload_len.to_le_bytes());
    out.extend_from_slice(&manifest_hash);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn sample_bundle_file_version(dir: &Path, version: &str, exe_body: &[u8]) -> PathBuf {
        let launcher = b"MZ-stub-launcher-bytes-for-unit-test";
        let bundled = build_portable_bundle(
            launcher,
            version,
            "file-toolbox-tauri.exe",
            &[
                ("file-toolbox-tauri.exe", exe_body),
                ("assets/native/pdfium.dll", b"fake-pdfium-dll-bytes-123456"),
                ("assets/ocr/ppocr_keys_v1.txt", "文件工具箱\n".as_bytes()),
            ],
        )
        .unwrap();
        let path = dir.join(format!("FileKit-{version}-Tauri-x64-portable.exe"));
        fs::write(&path, bundled).unwrap();
        path
    }

    fn sample_bundle_file(dir: &Path) -> PathBuf {
        sample_bundle_file_version(dir, "2.7.1", b"fake-tauri-executable-payload")
    }

    #[test]
    fn extracts_verifies_reuses_and_self_heals_while_preserving_user_files() {
        let temp = tempdir().unwrap();
        let bundle = sample_bundle_file(temp.path());
        let cache = temp.path().join("portable-runtime");

        // Cold extraction.
        let first = prepare_runtime(&bundle, &cache).unwrap();
        assert!(first.extracted);
        assert_eq!(
            fs::read(&first.entry_exe).unwrap(),
            b"fake-tauri-executable-payload"
        );
        assert_eq!(
            fs::read_to_string(first.runtime_dir.join("assets/ocr/ppocr_keys_v1.txt")).unwrap(),
            "文件工具箱\n"
        );

        // User-added extra note file inside the current runtime dir stays intact on warm start.
        let user_note = first.runtime_dir.join("user-note.txt");
        fs::write(&user_note, b"keep-me").unwrap();
        let second = prepare_runtime(&bundle, &cache).unwrap();
        assert!(!second.extracted);
        assert_eq!(second.runtime_dir, first.runtime_dir);
        assert_eq!(fs::read(&user_note).unwrap(), b"keep-me");

        // 1-byte corruption or deletion of a manifest DLL triggers in-place self-heal
        // WITHOUT deleting the user's extra file.
        let pdfium = first.runtime_dir.join("assets/native/pdfium.dll");
        let mut bytes = fs::read(&pdfium).unwrap();
        bytes[0] ^= 0xFF;
        fs::write(&pdfium, bytes).unwrap();
        let healed = prepare_runtime(&bundle, &cache).unwrap();
        assert!(healed.extracted);
        assert_eq!(fs::read(&pdfium).unwrap(), b"fake-pdfium-dll-bytes-123456");
        assert_eq!(
            fs::read(&user_note).unwrap(),
            b"keep-me",
            "self-heal must preserve non-program files"
        );

        // Deleting pdfium.dll completely also self-heals in place while keeping user_note.
        fs::remove_file(&pdfium).unwrap();
        let restored = prepare_runtime(&bundle, &cache).unwrap();
        assert!(restored.extracted);
        assert_eq!(fs::read(&pdfium).unwrap(), b"fake-pdfium-dll-bytes-123456");
        assert_eq!(fs::read(&user_note).unwrap(), b"keep-me");

        // Rogue untrusted DLL triggers refusal WITHOUT deleting the foreign file.
        let rogue = first.runtime_dir.join("hijack.dll");
        fs::write(&rogue, b"bad").unwrap();
        let err = prepare_runtime(&bundle, &cache).unwrap_err();
        assert!(err.contains("hijack.dll"), "unexpected error: {err}");
        assert!(
            rogue.exists(),
            "must not delete foreign DLL without ownership proof"
        );
        fs::remove_file(&rogue).unwrap();
    }

    #[test]
    fn never_deletes_unrelated_or_unowned_dirs_and_only_prunes_verified_old_caches() {
        let temp = tempdir().unwrap();
        let old_bundle = sample_bundle_file_version(temp.path(), "2.7.0", b"old-tauri-exe");
        let new_bundle = sample_bundle_file_version(temp.path(), "2.7.1", b"new-tauri-exe");
        let cache = temp.path().join("portable-runtime");

        // 1. Create a genuine owned 2.7.0 runtime cache.
        let old_owned = prepare_runtime(&old_bundle, &cache).unwrap();
        assert!(old_owned.runtime_dir.is_dir());

        // 2. Create an unrelated directory (like `review-only/unrelated.txt`), a dir
        //    with matching version-hash naming but no owner marker, and a fake dir missing EXE.
        let unrelated = cache.join("review-only");
        fs::create_dir_all(&unrelated).unwrap();
        fs::write(unrelated.join("unrelated.txt"), b"must stay").unwrap();

        let unowned_named = cache.join("2.6.9-abcdef012345");
        fs::create_dir_all(&unowned_named).unwrap();
        fs::write(unowned_named.join("file-toolbox-tauri.exe"), b"not-ours").unwrap();

        let missing_exe_owned = cache.join("2.6.8-000000000000");
        fs::create_dir_all(&missing_exe_owned).unwrap();
        fs::write(missing_exe_owned.join("keep.txt"), b"no exe here").unwrap();

        let foreign_staging = cache.join(".staging-other-app");
        fs::create_dir_all(&foreign_staging).unwrap();
        fs::write(foreign_staging.join("data.txt"), b"foreign staging").unwrap();

        // 3. Create a second genuine 2.7.0-like cache that ALSO holds a user file inside it:
        //    it must NOT be deleted because it contains unowned user data.
        let old_with_user_bundle =
            sample_bundle_file_version(temp.path(), "2.7.0", b"old-with-user-file-exe");
        let old_with_user = prepare_runtime(&old_with_user_bundle, &cache).unwrap();
        fs::write(old_with_user.runtime_dir.join("personal.txt"), b"keep").unwrap();

        // Now launch 2.7.1: ONLY the clean, verified, unlocked `old_owned` should be pruned!
        let current = prepare_runtime(&new_bundle, &cache).unwrap();
        assert!(current.runtime_dir.is_dir());
        assert!(
            !old_owned.runtime_dir.exists(),
            "verified clean stale cache should be pruned"
        );
        assert!(
            unrelated.join("unrelated.txt").is_file(),
            "unrelated folder must never be deleted"
        );
        assert!(
            unowned_named.join("file-toolbox-tauri.exe").is_file(),
            "unowned folder without valid marker must be preserved"
        );
        assert!(
            missing_exe_owned.join("keep.txt").is_file(),
            "folder missing entry exe must be preserved"
        );
        assert!(
            foreign_staging.join("data.txt").is_file(),
            "foreign .staging dir must be preserved"
        );
        assert!(
            old_with_user.runtime_dir.join("personal.txt").is_file(),
            "stale cache containing foreign user file must be preserved"
        );
    }

    #[test]
    fn preserves_locked_running_old_version_and_isolates_custom_cache_dir() {
        let temp = tempdir().unwrap();
        let old_bundle = sample_bundle_file_version(temp.path(), "2.7.0", b"running-old-exe");
        let new_bundle = sample_bundle_file_version(temp.path(), "2.7.1", b"running-new-exe");
        let custom_root = temp.path().join("shared-user-dir");
        let unrelated_in_custom = custom_root.join("my-project");
        fs::create_dir_all(&unrelated_in_custom).unwrap();
        fs::write(unrelated_in_custom.join("doc.txt"), b"important").unwrap();

        let isolated_base = resolve_custom_cache_dir(&custom_root);
        assert_eq!(isolated_base, custom_root.join(CUSTOM_CACHE_SUBDIR));
        assert_eq!(resolve_custom_cache_dir(&isolated_base), isolated_base);

        let old_rt = prepare_runtime(&old_bundle, &isolated_base).unwrap();
        // Hold exclusive handle on old entry EXE (simulating running old version on Windows).
        #[cfg(windows)]
        let _running_lock = {
            use std::os::windows::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .read(true)
                .share_mode(1) // FILE_SHARE_READ only -> DELETE open fails
                .open(&old_rt.entry_exe)
                .unwrap()
        };

        let _new_rt = prepare_runtime(&new_bundle, &isolated_base).unwrap();
        #[cfg(windows)]
        assert!(
            old_rt.entry_exe.is_file(),
            "running old version must not be deleted while locked"
        );
        assert!(
            unrelated_in_custom.join("doc.txt").is_file(),
            "shared custom root siblings must never be touched"
        );
    }

    #[test]
    fn rejects_tampered_trailer_manifest_and_path_traversal() {
        let temp = tempdir().unwrap();
        let bundle = sample_bundle_file(temp.path());
        let cache = temp.path().join("portable-runtime");

        let mut tampered = fs::read(&bundle).unwrap();
        let len = tampered.len();
        tampered[len - TRAILER_LEN as usize - 1] ^= 0x01;
        let bad_bundle = temp.path().join("bad.exe");
        fs::write(&bad_bundle, tampered).unwrap();
        let err = prepare_runtime(&bad_bundle, &cache).unwrap_err();
        assert!(
            err.contains("校验") || err.contains("解压") || err.contains("损坏"),
            "unexpected error: {err}"
        );

        assert!(validate_relative_path("../escape.dll").is_err());
        assert!(validate_relative_path("a\\b.dll").is_err());
        assert!(validate_relative_path("C:/abs.dll").is_err());
        assert!(validate_relative_path(OWNER_MARKER).is_err());
        assert!(validate_relative_path(STAGING_MARKER).is_err());
        assert!(validate_relative_path(".ready").is_err());
    }

    #[test]
    fn handles_concurrent_launches_and_rejects_junction_without_deleting_target() {
        let temp = tempdir().unwrap();
        let bundle = sample_bundle_file(temp.path());
        let cache = temp.path().join("concurrent-cache");

        // Spawn 4 concurrent threads preparing the exact same runtime simultaneously.
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let b = bundle.clone();
                let c = cache.clone();
                std::thread::spawn(move || prepare_runtime(&b, &c))
            })
            .collect();
        let results: Vec<_> = handles
            .into_iter()
            .map(|h| h.join().unwrap().unwrap())
            .collect();
        assert_eq!(results.len(), 4);
        assert!(results.iter().all(|r| r.entry_exe.is_file()));

        // On Windows, create an NTFS directory junction inside cache and verify prune never
        // follows or deletes its target, and prepare_runtime refuses a junction target dir.
        #[cfg(windows)]
        {
            let victim = temp.path().join("outside-victim");
            fs::create_dir_all(&victim).unwrap();
            fs::write(victim.join("keep.txt"), b"precious").unwrap();
            let junction = cache.join("2.6.0-111111111111");
            let status = std::process::Command::new("cmd")
                .args([
                    "/C",
                    "mklink",
                    "/J",
                    &junction.to_string_lossy(),
                    &victim.to_string_lossy(),
                ])
                .status();
            if status.is_ok_and(|s| s.success()) {
                assert!(is_reparse_or_symlink(&junction));
                let _ = prepare_runtime(&bundle, &cache).unwrap();
                assert!(
                    victim.join("keep.txt").is_file(),
                    "junction target must never be deleted"
                );
                // Remove junction cleanly without removing victim.
                let _ = fs::remove_dir(&junction);
            }
        }
    }

    #[test]
    fn stale_staging_cleanup_preserves_unlisted_files_and_only_removes_owned_artifacts() {
        let temp = tempdir().unwrap();
        let bundle = sample_bundle_file(temp.path());
        let cache = temp.path().join("staging-safety-cache");
        fs::create_dir_all(&cache).unwrap();

        let mut exe_file = File::open(&bundle).unwrap();
        let header = read_bundle_header(&mut exe_file).unwrap();
        let stale_time = SystemTime::now() - Duration::from_secs(300);

        let set_dir_mtime = |dir: &Path, when: SystemTime| {
            #[cfg(windows)]
            {
                use std::os::windows::ffi::OsStrExt;
                #[repr(C)]
                struct FileTime {
                    low: u32,
                    high: u32,
                }
                #[link(name = "kernel32")]
                extern "system" {
                    fn CreateFileW(
                        name: *const u16,
                        access: u32,
                        share: u32,
                        sec: *mut std::ffi::c_void,
                        disp: u32,
                        flags: u32,
                        tmpl: *mut std::ffi::c_void,
                    ) -> *mut std::ffi::c_void;
                    fn SetFileTime(
                        handle: *mut std::ffi::c_void,
                        creation: *const FileTime,
                        access: *const FileTime,
                        write: *const FileTime,
                    ) -> i32;
                    fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
                }
                const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
                const OPEN_EXISTING: u32 = 3;
                const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
                const WINDOWS_EPOCH_OFFSET_SECS: u64 = 11_644_473_600;
                let dur = when.duration_since(UNIX_EPOCH).unwrap();
                let ticks = (dur.as_secs() + WINDOWS_EPOCH_OFFSET_SECS) * 10_000_000
                    + (dur.subsec_nanos() as u64 / 100);
                let ft = FileTime {
                    low: (ticks & 0xFFFF_FFFF) as u32,
                    high: (ticks >> 32) as u32,
                };
                let wide: Vec<u16> = dir
                    .as_os_str()
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();
                unsafe {
                    let h = CreateFileW(
                        wide.as_ptr(),
                        FILE_WRITE_ATTRIBUTES,
                        7,
                        std::ptr::null_mut(),
                        OPEN_EXISTING,
                        FILE_FLAG_BACKUP_SEMANTICS,
                        std::ptr::null_mut(),
                    );
                    assert_ne!(h as isize, -1, "CreateFileW failed for {}", dir.display());
                    assert_ne!(SetFileTime(h, std::ptr::null(), &ft, &ft), 0);
                    CloseHandle(h);
                }
            }
            #[cfg(not(windows))]
            {
                let _ = (dir, when);
            }
        };

        // 1. Stale staging dir with legacy plain-text marker + unlisted foreign file:
        //    MUST preserve the unlisted file and directory.
        let legacy_with_foreign = cache.join(".filekit-staging-1001-111");
        fs::create_dir_all(&legacy_with_foreign).unwrap();
        fs::write(
            legacy_with_foreign.join(STAGING_MARKER),
            format!("{OWNER_APP_ID}\n"),
        )
        .unwrap();
        let foreign_legacy = legacy_with_foreign.join("handoff-review.txt");
        fs::write(&foreign_legacy, b"must stay intact").unwrap();
        set_dir_mtime(&legacy_with_foreign, stale_time);

        // 2. Stale staging dir with legacy plain-text marker ONLY (no other entries):
        //    cleanly removed.
        let legacy_empty = cache.join(".filekit-staging-1002-222");
        fs::create_dir_all(&legacy_empty).unwrap();
        fs::write(
            legacy_empty.join(STAGING_MARKER),
            format!("{OWNER_APP_ID}\n"),
        )
        .unwrap();
        set_dir_mtime(&legacy_empty, stale_time);

        // 3. Stale staging dir with structured StagingOwnerRecord + partial owned files +
        //    unlisted foreign file (both at root and inside owned subdir):
        //    MUST remove owned partial files, MUST preserve all unlisted files!
        let json_mixed_name = ".filekit-staging-1003-333";
        let json_mixed = cache.join(json_mixed_name);
        fs::create_dir_all(json_mixed.join("assets/native")).unwrap();
        let record_mixed = build_staging_record(json_mixed_name, &header.manifest);
        fs::write(
            json_mixed.join(STAGING_MARKER),
            serde_json::to_vec(&record_mixed).unwrap(),
        )
        .unwrap();
        // Partial interrupted owned file (shorter than raw_size)
        let partial_dll = json_mixed.join("assets/native/pdfium.dll");
        fs::write(&partial_dll, b"fake-pdfium").unwrap();
        // Complete owned file matching exact sha256
        let full_exe = json_mixed.join("file-toolbox-tauri.exe");
        fs::write(&full_exe, b"fake-tauri-executable-payload").unwrap();
        // Unlisted foreign files
        let foreign_root = json_mixed.join("handoff-review.txt");
        let foreign_nested = json_mixed.join("assets/native/user-note.txt");
        fs::write(&foreign_root, b"keep-root").unwrap();
        fs::write(&foreign_nested, b"keep-nested").unwrap();
        set_dir_mtime(&json_mixed, stale_time);

        // 4. Stale staging dir with structured StagingOwnerRecord + ONLY owned partial files:
        //    MUST be completely cleaned up!
        let json_clean_name = ".filekit-staging-1004-444";
        let json_clean = cache.join(json_clean_name);
        fs::create_dir_all(json_clean.join("assets/native")).unwrap();
        let record_clean = build_staging_record(json_clean_name, &header.manifest);
        fs::write(
            json_clean.join(STAGING_MARKER),
            serde_json::to_vec(&record_clean).unwrap(),
        )
        .unwrap();
        fs::write(json_clean.join("assets/native/pdfium.dll"), b"partial").unwrap();
        set_dir_mtime(&json_clean, stale_time);

        // 5. Fresh (<60s) staging dir with owned files: MUST be left untouched!
        let fresh_name = ".filekit-staging-1005-555";
        let fresh_dir = cache.join(fresh_name);
        fs::create_dir_all(&fresh_dir).unwrap();
        let record_fresh = build_staging_record(fresh_name, &header.manifest);
        fs::write(
            fresh_dir.join(STAGING_MARKER),
            serde_json::to_vec(&record_fresh).unwrap(),
        )
        .unwrap();
        let fresh_partial = fresh_dir.join("file-toolbox-tauri.exe");
        fs::write(&fresh_partial, b"partial-in-progress").unwrap();

        // Run portable runtime preparation (which runs prune_stale_caches).
        let prepared = prepare_runtime(&bundle, &cache).unwrap();
        assert!(prepared.entry_exe.is_file());

        // Verify case 1: legacy marker + unlisted file preserved.
        assert_eq!(fs::read(&foreign_legacy).unwrap(), b"must stay intact");
        // Verify case 2: legacy marker-only stale staging dir removed.
        assert!(
            !legacy_empty.exists(),
            "marker-only stale staging dir should be cleaned"
        );
        // Verify case 3: owned files removed, unlisted files preserved!
        assert!(!partial_dll.exists(), "owned partial dll should be cleaned");
        assert!(!full_exe.exists(), "owned full exe should be cleaned");
        assert!(
            !json_mixed.join(STAGING_MARKER).exists(),
            "staging marker cleaned once owned files removed"
        );
        assert_eq!(fs::read(&foreign_root).unwrap(), b"keep-root");
        assert_eq!(fs::read(&foreign_nested).unwrap(), b"keep-nested");
        // Verify case 4: clean owned-only stale staging dir completely removed.
        assert!(
            !json_clean.exists(),
            "owned-only stale staging dir should be removed"
        );
        // Verify case 5: fresh staging dir untouched.
        assert_eq!(fs::read(&fresh_partial).unwrap(), b"partial-in-progress");
    }
}
