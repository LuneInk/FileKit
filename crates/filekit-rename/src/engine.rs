use crate::rules::{split_ext, CompiledRule, PdfTextExtractor, PdfTitleExtractor, RenameRule};
use crate::undo::RenameUndoStore;
use chrono::Local;
use filekit_core::path_utils::{
    is_windows_reserved_stem, normalize_case_key, normalize_lexical_path,
    strip_windows_verbatim_prefix,
};
use filekit_core::win32::copy_stream_metadata;
use filekit_core::DesktopError;
use filekit_security::InputGuard;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;

/// Result item returned by `RenameEngine::preview_batch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenamePreviewItem {
    pub old: String,
    pub new: String,
}

/// Per-file outcome persisted for history and undo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileOperationRecord {
    pub original_path: String,
    pub new_path: String,
    pub operation_type: String,
    pub timestamp: String,
    pub success: bool,
    pub error_message: String,
}

/// Batch rename result returned to the desktop client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenameExecuteResult {
    pub total: usize,
    pub successful: usize,
    pub unchanged: usize,
    pub failed: usize,
    pub errors: Vec<String>,
    pub operations: Vec<FileOperationRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub undo_token: Option<String>,
}

/// Validate a target basename against Windows and cross-platform filename rules.
///
/// Mirrors `RenameEngine.validate_filename` with exact Chinese error messages.
pub fn validate_filename(filename: &str) -> Result<(), String> {
    if filename.trim().is_empty() {
        return Err("文件名为空".to_string());
    }

    if filename.encode_utf16().count() > 255 {
        return Err("文件名过长（超过255个字符）".to_string());
    }

    if filename.chars().any(|c| {
        matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || (c as u32) <= 0x1F
    }) {
        return Err("文件名包含无效字符".to_string());
    }

    let name_without_ext = split_ext(filename).0.to_uppercase();
    if is_windows_reserved_stem(&name_without_ext) {
        return Err(format!("文件名是系统保留名称: {name_without_ext}"));
    }

    if filename.ends_with('.') || filename.ends_with(' ') {
        return Err("文件名不能以点或空格结尾".to_string());
    }

    Ok(())
}

pub(crate) fn abs_path_string(path: &str) -> String {
    let p = Path::new(path);
    let abs = if p.is_absolute() {
        normalize_lexical_path(path)
    } else if let Ok(cwd) = std::env::current_dir() {
        normalize_lexical_path(&cwd.join(p).to_string_lossy())
    } else {
        normalize_lexical_path(path)
    };
    strip_windows_verbatim_prefix(&abs.to_string_lossy())
}

pub(crate) fn normalize_abs_case_key(path: &str) -> String {
    let abs = abs_path_string(path);
    normalize_case_key(Path::new(&abs))
}

fn path_basename(path: &str) -> &str {
    // A saved path may contain either separator.
    if let Some(pos) = path.rfind(['\\', '/']) {
        &path[pos + 1..]
    } else {
        path
    }
}

fn join_dir_and_name(output_dir: Option<&str>, filepath: &str, name: &str) -> String {
    match output_dir {
        Some(dir) if !dir.is_empty() => Path::new(dir).join(name).to_string_lossy().into_owned(),
        _ => {
            let parent = Path::new(filepath)
                .parent()
                .unwrap_or_else(|| Path::new(""));
            parent.join(name).to_string_lossy().into_owned()
        }
    }
}

fn now_local_iso() -> String {
    Local::now()
        .naive_local()
        .format("%Y-%m-%dT%H:%M:%S%.6f")
        .to_string()
}

fn copy_stream_with_buf(
    source: &mut fs::File,
    destination: &mut fs::File,
    buf: &mut [u8],
) -> io::Result<()> {
    loop {
        let n = source.read(buf)?;
        if n == 0 {
            break;
        }
        destination.write_all(&buf[..n])?;
    }
    destination.flush()?;
    Ok(())
}

/// A failed read or full disk must never leave an empty or partial final
/// file. Stage the copy on the destination volume and publish exclusively.
fn copy_to_unique_path(
    source_path: &str,
    target_path: &str,
    used_paths: &mut HashSet<String>,
    guard: &InputGuard,
    output_guard: Option<&filekit_security::output_guard::OutputGuard>,
    copy_buf: &mut [u8],
) -> Result<String, DesktopError> {
    let mut source = guard.open_input(source_path, false)?;
    let parent = Path::new(target_path)
        .parent()
        .ok_or_else(|| DesktopError::new("IO_ERROR", "没有有效的输出目录"))?;
    let mut staged = tempfile::Builder::new()
        .prefix(".filekit-copy-")
        .tempfile_in(parent)?;
    copy_stream_with_buf(&mut source, staged.as_file_mut(), copy_buf)?;
    staged.as_file().sync_all()?;
    // A large source or the selected directory could change during the copy.
    drop(guard.open_input(source_path, false)?);
    if let Some(grant) = output_guard {
        grant.check(parent)?;
    }

    let (base, ext) = split_ext(target_path);
    for counter in 0..10_000usize {
        let candidate = if counter == 0 {
            target_path.to_owned()
        } else {
            format!("{base}_副本{counter}{ext}")
        };
        let norm = normalize_abs_case_key(&candidate);
        if used_paths.contains(&norm) {
            continue;
        }
        match staged.persist_noclobber(&candidate) {
            Ok(destination) => {
                copy_stream_metadata(&source, &destination);
                used_paths.insert(norm);
                return Ok(candidate);
            }
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => staged = e.file,
            Err(e) => return Err(e.error.into()),
        }
    }

    Err(DesktopError::new(
        "UNIQUE_NAME_EXHAUSTED",
        format!("无法生成唯一文件名，已尝试 10000 个副本仍然冲突: {target_path}"),
    ))
}

/// Core batch rename engine with two-phase preflight conflict detection and InputGuard integration.
#[derive(Clone, Default)]
pub struct RenameEngine {
    pdf_text_extractor: Option<PdfTextExtractor>,
    pdf_title_extractor: Option<PdfTitleExtractor>,
    output_guard: Option<filekit_security::output_guard::OutputGuard>,
}

impl RenameEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_pdf_text_extractor(mut self, extractor: PdfTextExtractor) -> Self {
        self.pdf_text_extractor = Some(extractor);
        self
    }

    pub fn with_pdf_title_extractor(mut self, extractor: PdfTitleExtractor) -> Self {
        self.pdf_title_extractor = Some(extractor);
        self
    }

    pub fn with_output_guard(mut self, guard: filekit_security::output_guard::OutputGuard) -> Self {
        self.output_guard = Some(guard);
        self
    }

    pub fn set_pdf_text_extractor(&mut self, extractor: Option<PdfTextExtractor>) {
        self.pdf_text_extractor = extractor;
    }

    fn apply_compiled_rules(
        &self,
        original_filename: &str,
        file_index: usize,
        filepath: Option<&str>,
        compiled_rules: &[CompiledRule<'_>],
        guard: &InputGuard,
    ) -> Result<String, DesktopError> {
        if compiled_rules.is_empty() {
            return Ok(original_filename.to_owned());
        }
        let mut current = original_filename.to_owned();
        for rule in compiled_rules {
            current = rule.apply(
                &current,
                file_index,
                filepath,
                guard,
                self.pdf_text_extractor.as_ref(),
                self.pdf_title_extractor.as_ref(),
            )?;
        }
        Ok(current)
    }

    /// Generate a new basename by sequentially applying all `rules`.
    pub fn generate_new_filename(
        &self,
        original_filename: &str,
        file_index: usize,
        filepath: Option<&str>,
        rules: &[RenameRule],
        guard: &InputGuard,
    ) -> Result<String, DesktopError> {
        let compiled: Vec<CompiledRule<'_>> = rules.iter().map(CompiledRule::compile).collect();
        self.apply_compiled_rules(original_filename, file_index, filepath, &compiled, guard)
    }

    /// Preview target basenames for a batch of file paths.
    ///
    /// Returns `Vec<RenamePreviewItem { old, new }>` where `new` is the basename only.
    pub fn preview_batch(
        &self,
        files: &[String],
        rules: &[RenameRule],
        guard: &InputGuard,
    ) -> Result<Vec<RenamePreviewItem>, DesktopError> {
        let compiled: Vec<CompiledRule<'_>> = rules.iter().map(CompiledRule::compile).collect();
        let mut out = Vec::with_capacity(files.len());
        for (i, filepath) in files.iter().enumerate() {
            let basename = path_basename(filepath);
            let new_name =
                self.apply_compiled_rules(basename, i, Some(filepath.as_str()), &compiled, guard)?;
            out.push(RenamePreviewItem {
                old: filepath.clone(),
                new: new_name,
            });
        }
        Ok(out)
    }

    /// Execute a batch rename with two-phase preflight validation and conflict detection.
    pub fn execute_rename(
        &self,
        files: &[String],
        rules: &[RenameRule],
        save_method: &str,
        output_dir: Option<&str>,
        guard: &InputGuard,
    ) -> Result<RenameExecuteResult, DesktopError> {
        if files.iter().any(|p| p.is_empty()) {
            return Err(DesktopError::new(
                "INVALID_INPUT",
                "文件路径必须是非空字符串",
            ));
        }

        let mut results = RenameExecuteResult {
            total: files.len(),
            successful: 0,
            unchanged: 0,
            failed: 0,
            errors: Vec::new(),
            operations: Vec::with_capacity(files.len()),
            undo_token: None,
        };

        if files.is_empty() {
            results.errors.push("没有需要处理的文件".to_string());
            return Ok(results);
        }

        if rules.is_empty() {
            results.errors.push("没有设置重命名规则".to_string());
            return Ok(results);
        }

        let effective_output_dir = output_dir.filter(|s| !s.is_empty());
        let op_type = if save_method.is_empty() {
            "rename"
        } else {
            save_method
        };
        let compiled_rules: Vec<CompiledRule<'_>> =
            rules.iter().map(CompiledRule::compile).collect();

        // Phase 1: Preflight — compute and validate every target before mutating any file.
        let mut planned: Vec<FileOperationRecord> = Vec::with_capacity(files.len());
        let mut targets: HashSet<String> = if save_method == "overwrite" {
            HashSet::with_capacity(files.len())
        } else {
            HashSet::new()
        };
        let mut conflict = String::new();
        let batch_timestamp = now_local_iso();

        for (i, filepath) in files.iter().enumerate() {
            let mut record = FileOperationRecord {
                original_path: filepath.clone(),
                new_path: String::new(),
                operation_type: op_type.to_string(),
                timestamp: batch_timestamp.clone(),
                success: false,
                error_message: String::new(),
            };

            if !Path::new(filepath).exists() {
                record.error_message = "文件不存在".to_string();
                planned.push(record);
                continue;
            }

            let basename = path_basename(filepath);
            let name = match self.apply_compiled_rules(
                basename,
                i,
                Some(filepath.as_str()),
                &compiled_rules,
                guard,
            ) {
                Ok(n) => n,
                Err(exc) => {
                    record.error_message = format!("生成文件名失败: {exc}");
                    planned.push(record);
                    continue;
                }
            };

            if let Err(msg) = validate_filename(&name) {
                record.error_message = msg;
                planned.push(record);
                continue;
            }

            record.new_path = join_dir_and_name(effective_output_dir, filepath, &name);
            if save_method == "overwrite" {
                let target = normalize_abs_case_key(&record.new_path);
                if targets.contains(&target) {
                    conflict = format!(
                        "同一目录有多个文件将改为 {name}，请添加编号或调整规则。本批次未执行。"
                    );
                } else if conflict.is_empty()
                    && target != normalize_abs_case_key(filepath)
                    && fs::symlink_metadata(&record.new_path).is_ok()
                {
                    conflict = format!("目标文件 {name} 已存在，请调整规则。本批次未执行。");
                }
                targets.insert(target);
            }

            planned.push(record);
        }

        // Phase 2: Execute mutations (or fail cleanly if preflight found any conflict).
        let mut used_copy_paths: HashSet<String> = if save_method == "copy" {
            HashSet::with_capacity(files.len())
        } else {
            HashSet::new()
        };
        let mut copy_buf = if save_method == "copy" {
            vec![0u8; 64 * 1024]
        } else {
            Vec::new()
        };
        let mut output_dir_ready = effective_output_dir.is_none();

        for mut record in planned {
            let original_filename = path_basename(&record.original_path).to_string();
            let outcome: Result<(), String> = (|| {
                if !record.error_message.is_empty() {
                    return Err(record.error_message.clone());
                }
                if !conflict.is_empty() {
                    return Err(conflict.clone());
                }

                if let Some(g) = &self.output_guard {
                    let parent = Path::new(&record.new_path)
                        .parent()
                        .ok_or("没有有效的输出目录")?;
                    g.check(parent).map_err(|e| e.message)?;
                }
                if let Some(dir) = effective_output_dir {
                    if !output_dir_ready {
                        if !Path::new(dir).exists() {
                            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
                        }
                        output_dir_ready = true;
                    }
                }

                match save_method {
                    "overwrite" => {
                        if record.original_path == record.new_path {
                            guard
                                .open_input(&record.original_path, false)
                                .map_err(|e| e.message)?;
                            record.error_message = "文件名未改变".to_string();
                            results.unchanged += 1;
                        } else {
                            let dest_for_rename = if Path::new(&record.new_path).is_absolute() {
                                record.new_path.clone()
                            } else {
                                abs_path_string(&record.new_path)
                            };
                            guard
                                .rename_input(&record.original_path, &dest_for_rename)
                                .map_err(|e| e.message)?;
                        }
                        record.success = true;
                        results.successful += 1;
                        Ok(())
                    }
                    "copy" => {
                        let actual_path = copy_to_unique_path(
                            &record.original_path,
                            &record.new_path,
                            &mut used_copy_paths,
                            guard,
                            self.output_guard.as_ref(),
                            &mut copy_buf,
                        )
                        .map_err(|e| e.message)?;
                        record.new_path = actual_path;
                        record.success = true;
                        results.successful += 1;
                        Ok(())
                    }
                    other => Err(format!("不支持的保存方式: {other}")),
                }
            })();

            if let Err(err_msg) = outcome {
                record.success = false;
                record.error_message = err_msg.clone();
                results.failed += 1;
                results
                    .errors
                    .push(format!("处理文件失败 {original_filename}: {err_msg}"));
            }

            results.operations.push(record);
        }

        Ok(results)
    }

    /// Execute a batch rename and register changed successful operations into `undo_store`.
    pub fn execute_rename_with_undo(
        &self,
        files: &[String],
        rules: &[RenameRule],
        save_method: &str,
        output_dir: Option<&str>,
        guard: &InputGuard,
        undo_store: &RenameUndoStore,
    ) -> Result<RenameExecuteResult, DesktopError> {
        let mut result = self.execute_rename(files, rules, save_method, output_dir, guard)?;
        result.undo_token = undo_store.record_operations(&result.operations);
        Ok(result)
    }
}
