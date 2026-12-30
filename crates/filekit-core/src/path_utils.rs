use std::path::{Component, Path, PathBuf};

const RESERVED_WINDOWS_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", "COM¹", "COM²",
    "COM³", "LPT¹", "LPT²", "LPT³", "CONIN$", "CONOUT$",
];

pub fn strip_windows_verbatim_prefix(raw: &str) -> String {
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        raw.to_owned()
    }
}

pub fn normalize_lexical_path(path: &str) -> PathBuf {
    let raw = Path::new(path);
    let mut normalized = PathBuf::new();
    for component in raw.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !matches!(
                    normalized.components().next_back(),
                    Some(Component::RootDir | Component::Prefix(_)) | None
                ) {
                    normalized.pop();
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    normalized
}

pub fn normalize_case_key(path: &Path) -> String {
    let clean = strip_windows_verbatim_prefix(
        &normalize_lexical_path(&path.to_string_lossy()).to_string_lossy(),
    );
    #[cfg(windows)]
    {
        clean.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        clean
    }
}

pub fn is_windows_reserved_stem(stem: &str) -> bool {
    let upper = stem
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    RESERVED_WINDOWS_NAMES.contains(&upper.as_str())
}

/// Sanitize a user-supplied output filename for Windows.
pub fn safe_output_name(raw: &str, fallback: &str, require_pdf: bool) -> String {
    let base = Path::new(raw)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(raw)
        .trim();
    let mut cleaned: String = base
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
                || (c as u32) < 0x20
            {
                '_'
            } else {
                c
            }
        })
        .collect();
    cleaned = cleaned.trim().trim_end_matches(['.', ' ']).to_string();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        cleaned = fallback.to_string();
    }
    {
        let stem = Path::new(&cleaned)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&cleaned);
        if is_windows_reserved_stem(stem) {
            cleaned = format!("_{cleaned}");
        }
    }
    if cleaned.chars().count() > 110 {
        let stem = Path::new(&cleaned)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&cleaned)
            .to_string();
        let ext = Path::new(&cleaned)
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| e.chars().count() <= 16)
            .map(|e| format!(".{e}"))
            .unwrap_or_default();
        // A dot in a long document title is not necessarily an extension.
        let stem = if ext.is_empty() { &cleaned } else { &stem };
        let stem_max = 110usize.saturating_sub(ext.chars().count()).max(1);
        let truncated_stem: String = stem.chars().take(stem_max).collect();
        cleaned = format!("{}{}", truncated_stem.trim_end_matches(['.', ' ']), ext);
    }
    if require_pdf && !cleaned.to_ascii_lowercase().ends_with(".pdf") {
        cleaned.push_str(".pdf");
    }
    cleaned
}

/// Resolve `%APPDATA%\FileToolbox` (kept for backward compatibility with 2.7.1 data).
pub fn app_data_dir() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        if !appdata.trim().is_empty() {
            return PathBuf::from(appdata).join("FileToolbox");
        }
    }
    if let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")) {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join(".filetoolbox");
        }
    }
    std::env::temp_dir().join("FileToolbox")
}

/// Resolve `%LOCALAPPDATA%\FileToolbox` (for caches, updates, and worker logs).
pub fn local_app_data_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        if !local.trim().is_empty() {
            return PathBuf::from(local).join("FileToolbox");
        }
    }
    app_data_dir()
}
