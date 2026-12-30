use crate::commands::system::{open_with_os, reveal_in_folder};
use crate::engine::error::DesktopError;
use crate::security::{
    file_access_err, file_access_ok, io_to_file_access_error, same_path,
    strip_windows_verbatim_prefix, FileAccessResult, PathAuthorizer, MAX_SAVE_FILE_CONTENT_SIZE,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};
use tauri_plugin_dialog::DialogExt;
use url::Url;
use uuid::Uuid;

pub struct FileState {
    pub paths: Arc<PathAuthorizer>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileFilter {
    pub name: String,
    pub extensions: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenFilesOptions {
    pub filters: Option<Vec<FileFilter>>,
    pub multi: Option<bool>,
    pub title: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveFileOptions {
    pub content: String,
    pub default_name: Option<String>,
    pub filters: Option<Vec<FileFilter>>,
}

#[derive(Debug, Serialize)]
pub struct SaveFileResponse {
    pub saved: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FilePathStat {
    pub path: String,
    pub is_file: bool,
    pub is_directory: bool,
    pub size: u64,
}

fn stat_path(path: &str, authorizer: &PathAuthorizer) -> FileAccessResult<FilePathStat> {
    if path.trim().is_empty() {
        return file_access_err("invalid_argument", "路径不能为空", Some(path.into()));
    }
    if !authorizer.is_authorized_path(path) {
        return file_access_err("unauthorized", "路径尚未授权", Some(path.into()));
    }
    match fs::metadata(path) {
        Ok(metadata) => file_access_ok(FilePathStat {
            path: path.into(),
            is_file: metadata.is_file(),
            is_directory: metadata.is_dir(),
            size: metadata.len(),
        }),
        Err(error) => {
            let err = io_to_file_access_error(&error, Some(path.into()));
            FileAccessResult::Failure {
                ok: false,
                error: err,
            }
        }
    }
}

pub fn build_file_preview_url(canonical: &str) -> Result<String, DesktopError> {
    #[cfg(windows)]
    let base = "http://file-toolbox-preview.localhost/file";
    #[cfg(not(windows))]
    let base = "file-toolbox-preview://localhost/file";

    let mut url =
        Url::parse(base).map_err(|_| DesktopError::new("PREVIEW_URL_ERROR", "无法构建预览地址"))?;
    url.query_pairs_mut().append_pair("path", canonical);
    Ok(url.to_string())
}

#[tauri::command]
pub async fn open_files(
    app: tauri::AppHandle,
    options: Option<OpenFilesOptions>,
    state: tauri::State<'_, FileState>,
) -> Result<Vec<String>, DesktopError> {
    let selected = tauri::async_runtime::spawn_blocking(move || {
        let options = options.unwrap_or(OpenFilesOptions {
            filters: None,
            multi: None,
            title: None,
        });
        let mut dialog = app.dialog().file();
        if let Some(title) = options.title {
            dialog = dialog.set_title(title);
        }
        if let Some(filters) = options.filters {
            for filter in filters {
                let extensions: Vec<&str> = filter
                    .extensions
                    .iter()
                    .map(String::as_str)
                    .filter(|ext| *ext != "*")
                    .collect();
                if !extensions.is_empty() {
                    dialog = dialog.add_filter(filter.name, &extensions);
                }
            }
        }
        if options.multi.unwrap_or(true) {
            dialog.blocking_pick_files().unwrap_or_default()
        } else {
            dialog.blocking_pick_file().into_iter().collect::<Vec<_>>()
        }
    })
    .await
    .map_err(|error| {
        DesktopError::new("PATH_NOT_AUTHORIZED", format!("文件选择器失败: {error}"))
    })?;

    selected
        .into_iter()
        .map(|file| {
            let path = file.into_path().map_err(|error| {
                DesktopError::new("PATH_NOT_FOUND", format!("无法转换选择的路径: {error}"))
            })?;
            let authorized = state.paths.authorize_file(path)?;
            Ok(strip_windows_verbatim_prefix(&authorized.to_string_lossy()))
        })
        .collect()
}

#[tauri::command]
pub async fn open_directory(
    app: tauri::AppHandle,
    title: Option<String>,
    state: tauri::State<'_, FileState>,
) -> Result<String, DesktopError> {
    let selected = tauri::async_runtime::spawn_blocking(move || {
        let mut dialog = app.dialog().file();
        if let Some(title) = title {
            dialog = dialog.set_title(title);
        }
        dialog.blocking_pick_folder()
    })
    .await
    .map_err(|error| {
        DesktopError::new("PATH_NOT_AUTHORIZED", format!("目录选择器失败: {error}"))
    })?;

    let Some(selected) = selected else {
        return Ok(String::new());
    };
    let path = selected.into_path().map_err(|error| {
        DesktopError::new("PATH_NOT_FOUND", format!("无法转换选择的路径: {error}"))
    })?;
    let authorized = state.paths.authorize_directory(path)?;
    Ok(strip_windows_verbatim_prefix(&authorized.to_string_lossy()))
}

#[tauri::command(rename = "stat_paths")]
pub async fn stat_paths_command(
    paths: Vec<String>,
    state: tauri::State<'_, FileState>,
) -> Result<Vec<FileAccessResult<FilePathStat>>, DesktopError> {
    Ok(paths
        .iter()
        .map(|path| stat_path(path, &state.paths))
        .collect())
}

#[tauri::command]
pub async fn read_dir_files(
    dir_path: String,
    exts: Option<Vec<String>>,
    state: tauri::State<'_, FileState>,
) -> Result<FileAccessResult<Vec<String>>, DesktopError> {
    if dir_path.trim().is_empty() {
        return Ok(file_access_err(
            "invalid_argument",
            "目录路径不能为空",
            Some(dir_path),
        ));
    }
    if !state.paths.is_authorized_path(&dir_path) {
        return Ok(file_access_err(
            "unauthorized",
            "目录尚未授权",
            Some(dir_path),
        ));
    }
    let metadata = match fs::metadata(&dir_path) {
        Ok(meta) => meta,
        Err(error) => {
            return Ok(FileAccessResult::Failure {
                ok: false,
                error: io_to_file_access_error(&error, Some(dir_path)),
            })
        }
    };
    if !metadata.is_dir() {
        return Ok(file_access_err(
            "not_directory",
            "路径不是目录",
            Some(dir_path),
        ));
    }
    let entries = match fs::read_dir(&dir_path) {
        Ok(iter) => iter,
        Err(error) => {
            return Ok(FileAccessResult::Failure {
                ok: false,
                error: io_to_file_access_error(&error, Some(dir_path)),
            })
        }
    };
    let normalized_exts: Option<Vec<String>> = exts
        .filter(|list| !list.is_empty())
        .map(|list| list.into_iter().map(|e| e.to_ascii_lowercase()).collect());
    let mut results = Vec::new();
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(ref allowed) = normalized_exts {
            let lower = name.to_ascii_lowercase();
            if !allowed.iter().any(|suffix| lower.ends_with(suffix)) {
                continue;
            }
        }
        results.push(
            Path::new(&dir_path)
                .join(name)
                .to_string_lossy()
                .into_owned(),
        );
    }
    Ok(file_access_ok(results))
}

#[tauri::command]
pub async fn get_file_preview_url(
    file_path: String,
    state: tauri::State<'_, FileState>,
) -> Result<FileAccessResult<String>, DesktopError> {
    match state.paths.validated_reference_image_path(&file_path) {
        Ok(canonical) => match build_file_preview_url(&canonical) {
            Ok(url) => Ok(file_access_ok(url)),
            Err(error) => Ok(file_access_err("io_error", error.message, Some(file_path))),
        },
        Err(error) => Ok(FileAccessResult::Failure { ok: false, error }),
    }
}

#[tauri::command]
pub async fn document_open(
    path: String,
    state: tauri::State<'_, FileState>,
) -> Result<(), DesktopError> {
    let canonical = state.paths.validated_document_path(&path, false)?;
    open_with_os(&canonical)
}

#[tauri::command]
pub async fn document_reveal(
    path: String,
    state: tauri::State<'_, FileState>,
) -> Result<(), DesktopError> {
    let canonical = state.paths.validated_document_path(&path, false)?;
    reveal_in_folder(&canonical)
}

#[tauri::command]
pub async fn document_save_text_copy(
    app: tauri::AppHandle,
    path: String,
    state: tauri::State<'_, FileState>,
) -> Result<SaveFileResponse, DesktopError> {
    let source = state.paths.validated_document_path(&path, true)?;
    let default_name = Path::new(&source)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "ocr.txt".into());

    let picked = tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .file()
            .set_title("导出完整 OCR 文字")
            .set_file_name(&default_name)
            .add_filter("文字文件", &["txt"])
            .blocking_save_file()
    })
    .await
    .map_err(|error| DesktopError::new("SAVE_FAILED", format!("保存对话框失败: {error}")))?;

    let Some(picked) = picked else {
        return Ok(SaveFileResponse {
            saved: false,
            path: None,
        });
    };
    let target = picked
        .into_path()
        .map_err(|error| DesktopError::new("SAVE_FAILED", format!("保存路径无效: {error}")))?;
    let target_str = strip_windows_verbatim_prefix(&target.to_string_lossy());
    // Recheck source after blocking dialog so concurrent file swap cannot be exported.
    let source = state.paths.validated_document_path(&path, true)?;
    let is_txt = target
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("txt"));
    if !is_txt {
        return Err(DesktopError::new("SAVE_FAILED", "请保存为 .txt 文件"));
    }
    if !same_path(&source, &target_str) {
        let parent = target.parent().unwrap_or_else(|| Path::new("."));
        let temp: PathBuf = parent.join(format!(".ocr-export-{}.tmp", Uuid::new_v4().simple()));
        let copy_res = (|| -> Result<(), std::io::Error> {
            fs::copy(&source, &temp)?;
            crate::workspace::replace_file_atomic(&temp, &target)?;
            Ok(())
        })();
        if copy_res.is_err() {
            let _ = fs::remove_file(&temp);
        }
        copy_res
            .map_err(|error| DesktopError::new("SAVE_FAILED", format!("导出文字失败: {error}")))?;
    }
    Ok(SaveFileResponse {
        saved: true,
        path: Some(target_str),
    })
}

#[tauri::command]
pub async fn save_file(
    app: tauri::AppHandle,
    options: SaveFileOptions,
) -> Result<SaveFileResponse, DesktopError> {
    if options.content.len() > MAX_SAVE_FILE_CONTENT_SIZE {
        return Err(DesktopError::new(
            "SAVE_FAILED",
            "导出内容过大，请缩小筛选范围后重试",
        ));
    }
    let default_name = options
        .default_name
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "export.txt".into());
    let filters = options.filters;

    let picked = tauri::async_runtime::spawn_blocking(move || {
        let mut dialog = app.dialog().file().set_file_name(&default_name);
        if let Some(filters) = filters {
            for filter in filters {
                let extensions: Vec<&str> = filter
                    .extensions
                    .iter()
                    .map(String::as_str)
                    .filter(|ext| *ext != "*")
                    .collect();
                if !extensions.is_empty() {
                    dialog = dialog.add_filter(filter.name, &extensions);
                }
            }
        }
        dialog.blocking_save_file()
    })
    .await
    .map_err(|error| DesktopError::new("SAVE_FAILED", format!("保存对话框失败: {error}")))?;

    let Some(picked) = picked else {
        return Ok(SaveFileResponse {
            saved: false,
            path: None,
        });
    };
    let target = picked
        .into_path()
        .map_err(|error| DesktopError::new("SAVE_FAILED", format!("保存路径无效: {error}")))?;
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let temp: PathBuf = parent.join(format!(".filekit-export-{}.tmp", Uuid::new_v4().simple()));
    let write_res = (|| -> Result<(), std::io::Error> {
        fs::write(&temp, options.content.as_bytes())?;
        crate::workspace::replace_file_atomic(&temp, &target)?;
        Ok(())
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&temp);
    }
    write_res
        .map_err(|error| DesktopError::new("SAVE_FAILED", format!("写入文件失败: {error}")))?;
    Ok(SaveFileResponse {
        saved: true,
        path: Some(strip_windows_verbatim_prefix(&target.to_string_lossy())),
    })
}

pub fn mime_type_for_image(path: &str) -> &'static str {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => "application/octet-stream",
    }
}
