use crate::{
    capture_output_identity, decode_pdf_string, parse_invoice_info_from_text,
    sanitize_filename_component, split_ext, validate_filename, PdfTextExtractor, RenameEngine,
    RenameRule, RenameUndoStore, UndoOperation,
};
use filekit_security::{capture_identity, FileIdentity, InputGuard, PathKind};
use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};
use tempfile::tempdir;

fn unguarded() -> InputGuard {
    InputGuard::unguarded()
}

fn dir_entry_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn make_pdf_with_info_title(title_bytes: Vec<u8>, page_content: Option<&[u8]>) -> Vec<u8> {
    use lopdf::{dictionary, Document, Object, Stream};

    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let resources_id = doc.add_object(dictionary! {
        "Font" => dictionary! {
            "F1" => font_id,
        },
    });
    let content_bytes = page_content.unwrap_or(b"BT /F1 12 Tf 72 720 Td (Hello PDF) Tj ET");
    let content_id = doc.add_object(Stream::new(dictionary! {}, content_bytes.to_vec()));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        "Resources" => resources_id,
        "Contents" => content_id,
    });
    let pages = dictionary! {
        "Type" => "Pages",
        "Kids" => vec![page_id.into()],
        "Count" => 1,
    };
    doc.objects.insert(pages_id, Object::Dictionary(pages));
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);

    let info_id = doc.add_object(dictionary! {
        "Title" => Object::String(title_bytes, lopdf::StringFormat::Literal),
    });
    doc.trailer.set("Info", info_id);

    let mut buf = Vec::new();
    doc.save_to(&mut buf).expect("save synthetic pdf");
    buf
}

fn utf16be_with_bom(text: &str) -> Vec<u8> {
    let mut out = vec![0xFE, 0xFF];
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_be_bytes());
    }
    out
}

#[cfg(windows)]
fn set_readonly(path: &Path, readonly: bool) {
    let mut perms = fs::metadata(path).unwrap().permissions();
    perms.set_readonly(readonly);
    fs::set_permissions(path, perms).unwrap();
}

#[test]
fn split_ext_handles_dotfiles_and_multiple_extensions() {
    assert_eq!(split_ext("sample.txt"), ("sample", ".txt"));
    assert_eq!(split_ext("a.b.tar.gz"), ("a.b.tar", ".gz"));
    assert_eq!(split_ext("noext"), ("noext", ""));
    assert_eq!(split_ext(".bashrc"), (".bashrc", ""));
    assert_eq!(split_ext("..hidden"), ("..hidden", ""));
    assert_eq!(split_ext(".env.local"), (".env", ".local"));
    assert_eq!(split_ext("trailing."), ("trailing", "."));
    assert_eq!(split_ext("..."), ("...", ""));
    assert_eq!(split_ext(""), ("", ""));
    assert_eq!(split_ext(r"C:\dir.v1\file"), (r"C:\dir.v1\file", ""));
    assert_eq!(split_ext(r"C:\dir.v1\.bashrc"), (r"C:\dir.v1\.bashrc", ""));
    assert_eq!(
        split_ext(r"C:\dir.v1\中文.报告.pdf"),
        (r"C:\dir.v1\中文.报告", ".pdf")
    );
}

#[test]
fn rule_insert_text_and_unicode_slicing() {
    let engine = RenameEngine::new();
    let guard = unguarded();

    let prefix: RenameRule = serde_json::from_value(json!({
        "type": "insert_text",
        "text": "前置_",
        "position": "前缀"
    }))
    .unwrap();
    assert_eq!(
        engine
            .generate_new_filename("中文报告.pdf", 0, None, &[prefix], &guard)
            .unwrap(),
        "前置_中文报告.pdf"
    );

    let suffix: RenameRule = serde_json::from_value(json!({
        "type": "insert_text",
        "text": "_终稿"
    }))
    .unwrap();
    assert_eq!(
        engine
            .generate_new_filename("中文报告.pdf", 0, None, &[suffix], &guard)
            .unwrap(),
        "中文报告_终稿.pdf"
    );

    // 1-based char index with stringified number on Chinese stem
    let at_pos: RenameRule = serde_json::from_value(json!({
        "type": "insert_text",
        "text": "【2026】",
        "position": "指定位置",
        "index": "3"
    }))
    .unwrap();
    assert_eq!(
        engine
            .generate_new_filename("中文报告.pdf", 0, None, &[at_pos], &guard)
            .unwrap(),
        "中文【2026】报告.pdf"
    );

    // Clamped beyond end and <= 0
    let past_end: RenameRule = serde_json::from_value(json!({
        "type": "insert_text",
        "text": "_尾",
        "position": "指定位置",
        "index": 999
    }))
    .unwrap();
    assert_eq!(
        engine
            .generate_new_filename("中文.txt", 0, None, &[past_end], &guard)
            .unwrap(),
        "中文_尾.txt"
    );

    let before_start: RenameRule = serde_json::from_value(json!({
        "type": "insert_text",
        "text": "头_",
        "position": "指定位置",
        "index": 0
    }))
    .unwrap();
    assert_eq!(
        engine
            .generate_new_filename("中文.txt", 0, None, &[before_start], &guard)
            .unwrap(),
        "头_中文.txt"
    );
}

#[test]
fn rule_insert_number_stringified_and_width_validation() {
    let engine = RenameEngine::new();
    let guard = unguarded();

    let rule: RenameRule = serde_json::from_value(json!({
        "type": "insert_number",
        "prefix": "NO_",
        "start": "10",
        "step": "5",
        "digits": "4",
        "position": "前缀"
    }))
    .unwrap();
    assert_eq!(
        engine
            .generate_new_filename("文件.txt", 0, None, std::slice::from_ref(&rule), &guard)
            .unwrap(),
        "NO_0010文件.txt"
    );
    assert_eq!(
        engine
            .generate_new_filename("文件.txt", 2, None, &[rule], &guard)
            .unwrap(),
        "NO_0020文件.txt"
    );

    // digits < 1 clamped to 1
    let clamp_one: RenameRule = serde_json::from_value(json!({
        "type": "insert_number",
        "digits": 0,
        "start": 7
    }))
    .unwrap();
    assert_eq!(
        engine
            .generate_new_filename("a.txt", 0, None, &[clamp_one], &guard)
            .unwrap(),
        "a7.txt"
    );

    // digits > 255 errors in preview and fails in execute without touching disk
    let dir = tempdir().unwrap();
    let file = dir.path().join("sample.txt");
    fs::write(&file, b"keep").unwrap();
    let too_wide: RenameRule = serde_json::from_value(json!({
        "type": "insert_number",
        "digits": 256
    }))
    .unwrap();
    let err = engine
        .preview_batch(
            &[file.to_string_lossy().into_owned()],
            std::slice::from_ref(&too_wide),
            &guard,
        )
        .unwrap_err();
    assert_eq!(err.message, "编号位数不能超过 255");

    let exec = engine
        .execute_rename(
            &[file.to_string_lossy().into_owned()],
            &[too_wide],
            "overwrite",
            None,
            &guard,
        )
        .unwrap();
    assert_eq!(exec.failed, 1);
    assert_eq!(exec.successful, 0);
    assert!(exec.errors[0].contains("编号位数不能超过 255"));
    assert_eq!(fs::read(&file).unwrap(), b"keep");
}

#[test]
fn rule_delete_chars_all_modes_and_unicode() {
    let engine = RenameEngine::new();
    let guard = unguarded();

    // Specified substring
    let del_sub: RenameRule = serde_json::from_value(json!({
        "type": "delete_chars",
        "delete_type": "删除指定字符",
        "chars": "草稿_"
    }))
    .unwrap();
    assert_eq!(
        engine
            .generate_new_filename("草稿_项目计划.docx", 0, None, &[del_sub], &guard)
            .unwrap(),
        "项目计划.docx"
    );

    // First N Unicode chars
    let del_first: RenameRule = serde_json::from_value(json!({
        "type": "delete_chars",
        "delete_type": "删除前N个字符",
        "count": "2"
    }))
    .unwrap();
    assert_eq!(
        engine
            .generate_new_filename("中文测试文件.pdf", 0, None, &[del_first], &guard)
            .unwrap(),
        "测试文件.pdf"
    );

    // Last N Unicode chars + count <= 0 no-op regression
    let del_last_zero: RenameRule = serde_json::from_value(json!({
        "type": "delete_chars",
        "delete_type": "删除后N个字符",
        "count": 0
    }))
    .unwrap();
    assert_eq!(
        engine
            .generate_new_filename("中文测试.pdf", 0, None, &[del_last_zero], &guard)
            .unwrap(),
        "中文测试.pdf"
    );

    let del_last_two: RenameRule = serde_json::from_value(json!({
        "type": "delete_chars",
        "delete_type": "删除后N个字符",
        "count": 2
    }))
    .unwrap();
    assert_eq!(
        engine
            .generate_new_filename("中文测试.pdf", 0, None, &[del_last_two], &guard)
            .unwrap(),
        "中文.pdf"
    );

    // delete_patterns: letters, digits, chinese, symbols, custom_chars
    let del_patterns: RenameRule = serde_json::from_value(json!({
        "type": "delete_chars",
        "delete_type": "delete_patterns",
        "targets": ["letters", "symbols"],
        "custom_chars": "9"
    }))
    .unwrap();
    assert_eq!(
        engine
            .generate_new_filename("AbC-129_中文!.txt", 0, None, &[del_patterns], &guard)
            .unwrap(),
        "12中文.txt"
    );

    let del_chinese_digits: RenameRule = serde_json::from_value(json!({
        "type": "delete_chars",
        "delete_type": "delete_patterns",
        "targets": ["chinese", "digits"]
    }))
    .unwrap();
    assert_eq!(
        engine
            .generate_new_filename("Report2026年报.pdf", 0, None, &[del_chinese_digits], &guard)
            .unwrap(),
        "Report.pdf"
    );
}

#[test]
fn rule_replace_text_case_sensitivity_and_no_expand() {
    let engine = RenameEngine::new();
    let guard = unguarded();

    // Case-sensitive default
    let cs: RenameRule = serde_json::from_value(json!({
        "type": "replace_text",
        "find": "Draft",
        "replace": "Final"
    }))
    .unwrap();
    assert_eq!(
        engine
            .generate_new_filename("Draft_draft.txt", 0, None, &[cs], &guard)
            .unwrap(),
        "Final_draft.txt"
    );

    // Case-insensitive literal match with regex metachars and $1 in replacement (must NOT expand!)
    let ci: RenameRule = serde_json::from_value(json!({
        "type": "replace_text",
        "find": "[v1.0]",
        "replace": "$1_FINAL",
        "case_sensitive": false
    }))
    .unwrap();
    assert_eq!(
        engine
            .generate_new_filename("doc_[V1.0]_copy.txt", 0, None, &[ci], &guard)
            .unwrap(),
        "doc_$1_FINAL_copy.txt"
    );
}

#[test]
fn rule_change_extension_uniform_name_and_keep_chars() {
    let engine = RenameEngine::new();
    let guard = unguarded();

    let ext_no_dot: RenameRule = serde_json::from_value(json!({
        "type": "change_extension",
        "new_ext": "PDF"
    }))
    .unwrap();
    assert_eq!(
        engine
            .generate_new_filename("scan.jpeg", 0, None, &[ext_no_dot], &guard)
            .unwrap(),
        "scan.PDF"
    );

    let uniform: RenameRule = serde_json::from_value(json!({
        "type": "uniform_name",
        "base_name": "  合同扫描件  "
    }))
    .unwrap();
    assert_eq!(
        engine
            .generate_new_filename("IMG_999.pdf", 0, None, &[uniform], &guard)
            .unwrap(),
        "合同扫描件.pdf"
    );

    // keep_chars specified
    let keep_spec: RenameRule = serde_json::from_value(json!({
        "type": "keep_chars",
        "mode": "specified",
        "chars": "0123456789中"
    }))
    .unwrap();
    assert_eq!(
        engine
            .generate_new_filename("中A1文B23.txt", 0, None, &[keep_spec], &guard)
            .unwrap(),
        "中123.txt"
    );

    // keep_chars range: default 从右往左
    let keep_rtl: RenameRule = serde_json::from_value(json!({
        "type": "keep_chars",
        "mode": "range",
        "range": "2-5"
    }))
    .unwrap();
    assert_eq!(
        engine
            .generate_new_filename("中文文件1234.pdf", 0, None, &[keep_rtl], &guard)
            .unwrap(),
        "件123.pdf"
    );

    // keep_chars range: 从左往右, 0-3 treated as 1-3, reversed 4-2 treated as 2-4
    let keep_ltr: RenameRule = serde_json::from_value(json!({
        "type": "keep_chars",
        "mode": "range",
        "range": "0-3",
        "direction": "从左往右"
    }))
    .unwrap();
    assert_eq!(
        engine
            .generate_new_filename("中文文件1234.pdf", 0, None, &[keep_ltr], &guard)
            .unwrap(),
        "中文文.pdf"
    );

    let keep_oob: RenameRule = serde_json::from_value(json!({
        "type": "keep_chars",
        "mode": "range",
        "range": "50-60",
        "direction": "从左往右"
    }))
    .unwrap();
    assert_eq!(
        engine
            .generate_new_filename("abc.txt", 0, None, &[keep_oob], &guard)
            .unwrap(),
        ".txt"
    );

    let keep_zero_end: RenameRule = serde_json::from_value(json!({
        "type": "keep_chars",
        "mode": "range",
        "range": "0-0"
    }))
    .unwrap();
    assert_eq!(
        engine
            .generate_new_filename("abc.txt", 0, None, &[keep_zero_end], &guard)
            .unwrap(),
        "abc.txt"
    );
}

#[test]
fn rule_smart_recognize_txt_pdf_title_and_invoice() {
    let dir = tempdir().unwrap();
    let guard = unguarded();
    let engine = RenameEngine::new();

    // 1. Non-PDF UTF-8 BOM + invalid chars + multiline
    let txt_path = dir.path().join("raw.txt");
    let mut txt_bytes = vec![0xEF, 0xBB, 0xBF];
    txt_bytes.extend_from_slice("  年度总结: 2026/Q1? \r\n第二行忽略".as_bytes());
    fs::write(&txt_path, &txt_bytes).unwrap();

    let txt_rule: RenameRule = serde_json::from_value(json!({
        "type": "smart_recognize",
        "mode": "content_title",
        "position": "覆盖原名"
    }))
    .unwrap();
    assert_eq!(
        engine
            .generate_new_filename(
                "raw.txt",
                0,
                Some(&txt_path.to_string_lossy()),
                &[txt_rule],
                &guard
            )
            .unwrap(),
        "年度总结_ 2026_Q1_.txt"
    );

    // Non-PDF insert at 1-based position in Chinese filename
    let txt_pos_rule: RenameRule = serde_json::from_value(json!({
        "type": "smart_recognize",
        "mode": "content_title",
        "position": "指定位置",
        "index": "2"
    }))
    .unwrap();
    assert_eq!(
        engine
            .generate_new_filename(
                "甲乙.txt",
                0,
                Some(&txt_path.to_string_lossy()),
                &[txt_pos_rule],
                &guard
            )
            .unwrap(),
        "甲年度总结_ 2026_Q1_乙.txt"
    );

    // 2. PDF /Info /Title encoded as UTF-16BE BOM (Chinese)
    let pdf_utf16 = dir.path().join("doc1.pdf");
    fs::write(
        &pdf_utf16,
        make_pdf_with_info_title(utf16be_with_bom("财务审计报告 2026"), None),
    )
    .unwrap();
    let pdf_title_rule: RenameRule = serde_json::from_value(json!({
        "type": "smart_recognize",
        "mode": "content_title",
        "position": "覆盖原名"
    }))
    .unwrap();
    assert_eq!(
        engine
            .generate_new_filename(
                "doc1.pdf",
                0,
                Some(&pdf_utf16.to_string_lossy()),
                std::slice::from_ref(&pdf_title_rule),
                &guard
            )
            .unwrap(),
        "财务审计报告 2026.pdf"
    );

    // 3. PDF /Info /Title encoded in PDFDocEncoding (e.g. Euro 0xA0 and em-dash 0x84)
    assert_eq!(decode_pdf_string(&[0x41, 0x84, 0xA0, 0x31]), "A—€1");
    let pdf_docenc = dir.path().join("doc2.pdf");
    fs::write(
        &pdf_docenc,
        make_pdf_with_info_title(vec![b'R', b'e', b'p', b'o', b'r', b't', 0x84, b'1'], None),
    )
    .unwrap();
    assert_eq!(
        engine
            .generate_new_filename(
                "doc2.pdf",
                0,
                Some(&pdf_docenc.to_string_lossy()),
                &[pdf_title_rule],
                &guard
            )
            .unwrap(),
        "Report—1.pdf"
    );

    // 4. Invoice text parser edge cases
    assert_eq!(
        parse_invoice_info_from_text(
            "电子普通发票\n发票代码：044032001104\n发票号码: 87654321\n开票日期 2026年3月5日"
        ),
        "2026-03-05_87654321_1104"
    );
    assert_eq!(
        parse_invoice_info_from_text("发票代码 1100234567  开票日期：2025/11/9"),
        "2025-11-09_4567"
    );

    // 5. PDF invoice_info with pluggable PdfTextExtractor hook (e.g. PDFium injection)
    let extractor: PdfTextExtractor = Arc::new(|_path, bytes| {
        if bytes.starts_with(b"%PDF-") {
            Some("开票日期：2026.4.7  发票号码：12345678  发票代码: 011002100999".to_string())
        } else {
            None
        }
    });
    let pdf_engine = RenameEngine::new().with_pdf_text_extractor(extractor);
    let invoice_rule: RenameRule = serde_json::from_value(json!({
        "type": "smart_recognize",
        "mode": "invoice_info",
        "position": "覆盖原名"
    }))
    .unwrap();
    assert_eq!(
        pdf_engine
            .generate_new_filename(
                "doc1.pdf",
                0,
                Some(&pdf_utf16.to_string_lossy()),
                &[invoice_rule],
                &guard
            )
            .unwrap(),
        "2026-04-07_12345678_0999.pdf"
    );

    // 6. Sanitize component truncation by char count
    let long_cn = format!("  {}... ", "汉".repeat(90));
    let sanitized = sanitize_filename_component(&long_cn, 80);
    assert_eq!(sanitized.chars().count(), 80);
}

#[test]
fn validate_filename_all_rules_and_chinese_messages() {
    assert_eq!(validate_filename(""), Err("文件名为空".to_string()));
    assert_eq!(validate_filename("   "), Err("文件名为空".to_string()));

    let ok_255 = "中".repeat(255);
    assert!(validate_filename(&ok_255).is_ok());
    let too_long_256 = "中".repeat(256);
    assert_eq!(
        validate_filename(&too_long_256),
        Err("文件名过长（超过255个字符）".to_string())
    );

    for bad in [
        "a<b.txt",
        "a:b.txt",
        "a/b.txt",
        "a\\b.txt",
        "a|b.txt",
        "a\x01b.txt",
    ] {
        assert_eq!(
            validate_filename(bad),
            Err("文件名包含无效字符".to_string()),
            "expected invalid char error for {bad:?}"
        );
    }

    for reserved in [
        "CON", "con.txt", "PRN.pdf", "aux", "NUL.log", "COM1.dat", "LPT9.txt",
    ] {
        let err = validate_filename(reserved).unwrap_err();
        assert!(
            err.starts_with("文件名是系统保留名称: "),
            "unexpected error for {reserved}: {err}"
        );
    }

    assert_eq!(
        validate_filename("report."),
        Err("文件名不能以点或空格结尾".to_string())
    );
    assert_eq!(
        validate_filename("report "),
        Err("文件名不能以点或空格结尾".to_string())
    );

    assert!(validate_filename(".gitignore").is_ok());
    assert!(validate_filename("CON1.txt").is_ok());
    assert!(validate_filename("备份🗂 Name.txt").is_ok());
    assert!(validate_filename(&"🗂".repeat(128)).is_err());
    assert!(validate_filename("COM1.副本.txt").is_err());
    assert!(validate_filename("NUL .log").is_err());
    assert!(validate_filename("LPT².jpg").is_err());
}

#[test]
fn windows_alignment_names_and_case_only_rename_roundtrip() {
    let dir = tempdir().unwrap();
    let original = dir.path().join("sample.txt");
    fs::write(&original, b"preserve original bytes").unwrap();

    let engine = RenameEngine::new();
    let store = RenameUndoStore::new();
    let guard = unguarded();

    // Exercise every UTF-16 alignment length across ASCII, CJK, and emoji
    for prefix in ["SAMPLE", "报告 预览", "备份🗂 Name"] {
        for length in 0..8 {
            let stem = format!("{prefix}{}", "x".repeat(length));
            let rules = vec![RenameRule::UniformName {
                base_name: stem.clone(),
            }];
            let result = engine
                .execute_rename_with_undo(
                    &[original.to_string_lossy().into_owned()],
                    &rules,
                    "overwrite",
                    None,
                    &guard,
                    &store,
                )
                .unwrap();
            assert_eq!(result.successful, 1, "failed for stem {stem}: {result:?}");
            assert_eq!(result.failed, 0);
            assert_eq!(dir_entry_names(dir.path()), vec![format!("{stem}.txt")]);

            let token = result.undo_token.expect("expected undo token");
            let undo = store.undo(&token);
            assert!(undo.failed.is_empty(), "undo failed for {stem}: {undo:?}");
            assert_eq!(undo.restored.len(), 1);
            assert_eq!(dir_entry_names(dir.path()), vec!["sample.txt".to_string()]);
            assert_eq!(fs::read(&original).unwrap(), b"preserve original bytes");
            assert!(!store.contains_token(&token));
        }
    }

    // Explicit Windows case-only rename + follow-up + clobber refusal
    let case_rules = vec![RenameRule::UniformName {
        base_name: "SAMPLE".to_string(),
    }];
    let res = engine
        .execute_rename_with_undo(
            &[original.to_string_lossy().into_owned()],
            &case_rules,
            "overwrite",
            None,
            &guard,
            &store,
        )
        .unwrap();
    assert_eq!(res.successful, 1);
    let upper_path = PathBuf::from(&res.operations[0].new_path);
    assert_eq!(dir_entry_names(dir.path()), vec!["SAMPLE.txt".to_string()]);
    assert_eq!(fs::read(&upper_path).unwrap(), b"preserve original bytes");

    let undo = store.undo(res.undo_token.as_deref().unwrap());
    assert!(undo.failed.is_empty(), "{undo:?}");
    assert_eq!(dir_entry_names(dir.path()), vec!["sample.txt".to_string()]);
}

#[test]
fn unchanged_and_mixed_batch_accounting() {
    let dir = tempdir().unwrap();
    let sample = dir.path().join("sample.txt");
    let other = dir.path().join("other.txt");
    fs::write(&sample, b"one").unwrap();
    fs::write(&other, b"two").unwrap();

    let engine = RenameEngine::new();
    let store = RenameUndoStore::new();
    let guard = unguarded();

    // Unchanged only -> no undo token
    let unchanged_res = engine
        .execute_rename_with_undo(
            &[sample.to_string_lossy().into_owned()],
            &[RenameRule::UniformName {
                base_name: "sample".to_string(),
            }],
            "overwrite",
            None,
            &guard,
            &store,
        )
        .unwrap();
    assert_eq!(unchanged_res.successful, 1);
    assert_eq!(unchanged_res.unchanged, 1);
    assert_eq!(unchanged_res.operations[0].error_message, "文件名未改变");
    assert!(unchanged_res.undo_token.is_none());

    // Mixed batch -> only changed file in undo
    let mixed_res = engine
        .execute_rename_with_undo(
            &[
                sample.to_string_lossy().into_owned(),
                other.to_string_lossy().into_owned(),
            ],
            &[RenameRule::ReplaceText {
                find: "sample".to_string(),
                replace: "changed".to_string(),
                case_sensitive: true,
            }],
            "overwrite",
            None,
            &guard,
            &store,
        )
        .unwrap();
    assert_eq!(
        (mixed_res.successful, mixed_res.unchanged, mixed_res.failed),
        (2, 1, 0)
    );
    let token = mixed_res.undo_token.expect("undo token");
    let undo = store.undo(&token);
    assert!(undo.failed.is_empty());
    assert_eq!(undo.restored.len(), 1);
    assert_eq!(undo.restored[0].to, sample.to_string_lossy());
    assert_eq!(fs::read(&other).unwrap(), b"two");
}

#[test]
fn overwrite_preflight_rejects_collisions_and_occupied_before_mutating() {
    let dir = tempdir().unwrap();
    let a = dir.path().join("sample.txt");
    let b = dir.path().join("other.txt");
    let occupied = dir.path().join("other_new.txt");
    fs::write(&a, b"first").unwrap();
    fs::write(&b, b"second").unwrap();
    fs::write(&occupied, b"existing").unwrap();

    let engine = RenameEngine::new();
    let store = RenameUndoStore::new();
    let guard = unguarded();

    let files = vec![
        a.to_string_lossy().into_owned(),
        b.to_string_lossy().into_owned(),
    ];

    // Intra-batch collision
    let dup = engine
        .execute_rename_with_undo(
            &files,
            &[RenameRule::UniformName {
                base_name: "collision".to_string(),
            }],
            "overwrite",
            None,
            &guard,
            &store,
        )
        .unwrap();
    assert_eq!((dup.successful, dup.failed), (0, 2));
    assert!(dup.errors[0].contains("多个文件"));
    assert!(dup.undo_token.is_none());

    // Existing file on disk
    let occ = engine
        .execute_rename_with_undo(
            &files,
            &[RenameRule::InsertText {
                text: "_new".to_string(),
                position: "后缀".to_string(),
                index: 1,
            }],
            "overwrite",
            None,
            &guard,
            &store,
        )
        .unwrap();
    assert_eq!((occ.successful, occ.failed), (0, 2));
    assert!(occ.errors[0].contains("已存在"));
    assert!(occ.undo_token.is_none());

    // Verify 0 files touched on disk
    assert_eq!(fs::read(&a).unwrap(), b"first");
    assert_eq!(fs::read(&b).unwrap(), b"second");
    assert_eq!(fs::read(&occupied).unwrap(), b"existing");
    assert_eq!(
        dir_entry_names(dir.path()),
        vec!["other.txt", "other_new.txt", "sample.txt"]
    );
}

#[test]
fn enforced_input_guard_rejects_replaced_source() {
    let dir = tempdir().unwrap();
    let src = dir.path().join("input.txt");
    fs::write(&src, b"original").unwrap();

    let saved = capture_identity(&src.to_string_lossy(), PathKind::File).unwrap();
    let mut map = HashMap::new();
    map.insert(
        src.to_string_lossy().into_owned(),
        FileIdentity {
            dev: saved.dev,
            ino: saved.ino,
            size: saved.size,
            mtime_ns: saved.mtime_ns,
            canonical: Some(saved.canonical),
        },
    );
    let guard = InputGuard::enforced(map);

    // Swap file out from under the path after authorization
    fs::rename(&src, dir.path().join("input.old")).unwrap();
    fs::write(&src, b"private replacement").unwrap();

    let engine = RenameEngine::new();
    let res = engine
        .execute_rename(
            &[src.to_string_lossy().into_owned()],
            &[RenameRule::UniformName {
                base_name: "changed".to_string(),
            }],
            "overwrite",
            None,
            &guard,
        )
        .unwrap();
    assert_eq!(res.successful, 0);
    assert_eq!(res.failed, 1);
    assert_eq!(fs::read(&src).unwrap(), b"private replacement");
    assert!(!dir.path().join("changed.txt").exists());
    let copy = engine
        .execute_rename(
            &[src.to_string_lossy().into_owned()],
            &[RenameRule::UniformName {
                base_name: "copy".into(),
            }],
            "copy",
            None,
            &guard,
        )
        .unwrap();
    assert_eq!(copy.failed, 1);
    assert_eq!(dir_entry_names(dir.path()), vec!["input.old", "input.txt"]);
}

#[test]
fn copy_mode_unique_suffix_and_metadata_preservation() {
    let dir = tempdir().unwrap();
    let src = dir.path().join("input.txt");
    fs::write(&src, b"normal content").unwrap();

    let target_mtime = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    {
        let file = fs::OpenOptions::new().write(true).open(&src).unwrap();
        let times = fs::FileTimes::new()
            .set_accessed(target_mtime)
            .set_modified(target_mtime);
        file.set_times(times).unwrap();
    }
    #[cfg(windows)]
    set_readonly(&src, true);

    let engine = RenameEngine::new();
    let guard = unguarded();

    // No-op rule in copy mode same directory -> creates input_副本1.txt
    let res = engine
        .execute_rename(
            &[src.to_string_lossy().into_owned()],
            &[RenameRule::ReplaceText {
                find: String::new(),
                replace: String::new(),
                case_sensitive: true,
            }],
            "copy",
            None,
            &guard,
        )
        .unwrap();
    assert_eq!(res.successful, 1, "{res:?}");
    let copied = PathBuf::from(&res.operations[0].new_path);
    assert_eq!(
        copied.file_name().unwrap().to_str().unwrap(),
        "input_副本1.txt"
    );
    assert_eq!(fs::read(&copied).unwrap(), b"normal content");

    let copied_meta = fs::metadata(&copied).unwrap();
    let copied_mtime = copied_meta.modified().unwrap();
    assert_eq!(
        copied_mtime.duration_since(UNIX_EPOCH).unwrap().as_secs(),
        1_600_000_000
    );
    #[cfg(windows)]
    {
        assert!(copied_meta.permissions().readonly());
        // Clean readonly so tempdir drops cleanly on Windows
        set_readonly(&src, false);
        set_readonly(&copied, false);
    }
}

#[test]
fn copy_undo_tamper_rejection_and_retry() {
    let dir = tempdir().unwrap();
    let src = dir.path().join("input.txt");
    fs::write(&src, b"original").unwrap();

    let engine = RenameEngine::new();
    let store = RenameUndoStore::new();
    let guard = unguarded();

    let make_copy = || {
        let res = engine
            .execute_rename_with_undo(
                &[src.to_string_lossy().into_owned()],
                &[RenameRule::InsertText {
                    text: "_copy".to_string(),
                    position: "后缀".to_string(),
                    index: 1,
                }],
                "copy",
                Some(&dir.path().to_string_lossy()),
                &guard,
                &store,
            )
            .unwrap();
        let token = res.undo_token.unwrap();
        let copied = PathBuf::from(&res.operations[0].new_path);
        (token, copied)
    };

    // A missing or edited original must never leave a user without the original bytes.
    {
        let (token, copied) = make_copy();
        fs::remove_file(&src).unwrap();
        assert!(store.undo(&token).failed[0].error.contains("原件缺失"));
        fs::write(&src, b"modified").unwrap();
        assert!(store.undo(&token).failed[0]
            .error
            .contains("原件内容已更改"));
        assert_eq!(fs::read(&copied).unwrap(), b"original");
        fs::write(&src, b"original").unwrap();
        #[cfg(windows)]
        set_readonly(&copied, true);
        let result = store.undo(&token);
        assert!(result.failed.is_empty(), "{result:?}");
        assert!(!copied.exists());
        assert!(!store.contains_token(&token));
    }

    // 1. Rejects atomic replacement with different content & retains token
    {
        let (token, copied) = make_copy();
        let repl = dir.path().join("replacement1");
        fs::write(&repl, b"later work").unwrap();
        fs::rename(&repl, &copied).unwrap();

        let undone = store.undo(&token);
        assert!(copied.exists());
        assert_eq!(fs::read(&copied).unwrap(), b"later work");
        assert!(undone.restored.is_empty());
        assert_eq!(undone.failed.len(), 1);
        assert!(store.contains_token(&token));
        fs::remove_file(&copied).unwrap();
    }

    // 2. Rejects in-place content change EVEN WITH restored identical mtime
    {
        let (token, copied) = make_copy();
        let before_meta = fs::metadata(&copied).unwrap();
        let orig_mtime = before_meta.modified().unwrap();
        let orig_atime = before_meta.accessed().unwrap();

        fs::write(&copied, b"modified").unwrap();
        {
            let f = fs::OpenOptions::new().write(true).open(&copied).unwrap();
            f.set_times(
                fs::FileTimes::new()
                    .set_accessed(orig_atime)
                    .set_modified(orig_mtime),
            )
            .unwrap();
        }
        let undone = store.undo(&token);
        assert!(copied.exists());
        assert_eq!(undone.failed.len(), 1);

        // Retry succeeds once original bytes + metadata are restored
        fs::write(&copied, b"original").unwrap();
        {
            let f = fs::OpenOptions::new().write(true).open(&copied).unwrap();
            f.set_times(
                fs::FileTimes::new()
                    .set_accessed(orig_atime)
                    .set_modified(orig_mtime),
            )
            .unwrap();
        }
        let retried = store.undo(&token);
        assert!(retried.failed.is_empty(), "{retried:?}");
        assert!(!copied.exists());
        assert!(!store.contains_token(&token));
    }

    // 3. Rejects different file object even with identical bytes and mtime
    {
        let (token, copied) = make_copy();
        let before_meta = fs::metadata(&copied).unwrap();
        let orig_mtime = before_meta.modified().unwrap();
        let orig_atime = before_meta.accessed().unwrap();

        let repl = dir.path().join("replacement2");
        fs::write(&repl, b"original").unwrap();
        {
            let f = fs::OpenOptions::new().write(true).open(&repl).unwrap();
            f.set_times(
                fs::FileTimes::new()
                    .set_accessed(orig_atime)
                    .set_modified(orig_mtime),
            )
            .unwrap();
        }
        fs::rename(&repl, &copied).unwrap();

        let undone = store.undo(&token);
        assert_eq!(undone.failed.len(), 1);
        assert!(copied.exists());
        fs::remove_file(&copied).unwrap();
    }
}

#[test]
fn partial_undo_retry_ambiguous_op_and_fifo_eviction() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("first.txt"), b"first").unwrap();
    let first_new = dir.path().join("first-new.txt");
    let second_new = dir.path().join("second-new.txt");
    let second_orig = dir.path().join("second.txt");
    fs::write(&first_new, b"first").unwrap();
    fs::write(&second_new, b"second").unwrap();
    fs::write(&second_orig, b"conflict").unwrap();

    let store = RenameUndoStore::new();
    let ops = vec![
        UndoOperation {
            original_path: dir.path().join("first.txt").to_string_lossy().into_owned(),
            new_path: first_new.to_string_lossy().into_owned(),
            operation_type: "copy".to_string(),
            success: true,
            identity: Some(capture_output_identity(&first_new.to_string_lossy()).unwrap()),
        },
        UndoOperation {
            original_path: second_orig.to_string_lossy().into_owned(),
            new_path: second_new.to_string_lossy().into_owned(),
            operation_type: "overwrite".to_string(),
            success: true,
            identity: Some(capture_output_identity(&second_new.to_string_lossy()).unwrap()),
        },
    ];
    store.insert_raw_for_token("partial-token", ops);

    // First attempt: copy removed, overwrite blocked by conflict
    let first_try = store.undo("partial-token");
    assert_eq!(first_try.restored.len(), 1);
    assert_eq!(first_try.restored[0].operation.as_deref(), Some("copy"));
    assert_eq!(first_try.failed.len(), 1);
    assert_eq!(first_try.failed[0].error, "原路径已存在，跳过避免覆盖");
    assert!(!first_new.exists());
    assert!(store.contains_token("partial-token"));

    // Clear conflict -> retry restores only the remaining overwrite and removes token
    fs::remove_file(&second_orig).unwrap();
    let second_try = store.undo("partial-token");
    assert!(second_try.failed.is_empty(), "{second_try:?}");
    assert_eq!(second_try.restored.len(), 1);
    assert!(second_try.restored[0].operation.is_none());
    assert_eq!(fs::read(&second_orig).unwrap(), b"second");
    assert!(!store.contains_token("partial-token"));

    // Ambiguous operation type cannot remove file
    store.insert_raw_for_token(
        "ambiguous",
        vec![UndoOperation {
            original_path: dir.path().join("prior.txt").to_string_lossy().into_owned(),
            new_path: second_orig.to_string_lossy().into_owned(),
            operation_type: "unknown".to_string(),
            success: true,
            identity: Some(capture_output_identity(&second_orig.to_string_lossy()).unwrap()),
        }],
    );
    let ambig = store.undo("ambiguous");
    assert!(ambig.restored.is_empty());
    assert_eq!(ambig.failed[0].error, "无法核实操作类型，已保留文件");
    assert_eq!(fs::read(&second_orig).unwrap(), b"second");

    // Empty & invalid tokens
    assert_eq!(store.undo("").failed[0].error, "缺少撤销令牌");
    assert_eq!(
        store.undo("does-not-exist").failed[0].error,
        "撤销令牌无效或已使用"
    );

    // Bounded FIFO store eviction (tokens cap and total operations cap)
    let bounded = RenameUndoStore::with_limits(3, 5);
    let dummy_op = UndoOperation {
        original_path: "a".to_string(),
        new_path: "b".to_string(),
        operation_type: "overwrite".to_string(),
        success: true,
        identity: None,
    };
    bounded.insert_raw_for_token("t1", vec![dummy_op.clone(), dummy_op.clone()]);
    bounded.insert_raw_for_token("t2", vec![dummy_op.clone(), dummy_op.clone()]);
    bounded.insert_raw_for_token("t3", vec![dummy_op.clone()]);
    assert_eq!(bounded.token_count(), 3);
    assert_eq!(bounded.total_operations(), 5);

    // Adding t4 (2 ops) exceeds both max_tokens=3 and max_ops=5 -> evicts oldest until within bounds
    bounded.insert_raw_for_token("t4", vec![dummy_op.clone(), dummy_op.clone()]);
    assert!(!bounded.contains_token("t1"));
    assert!(bounded.token_count() <= 3);
    assert!(bounded.total_operations() <= 5);
    assert!(bounded.contains_token("t4"));
}

#[test]
fn batch_smoke_test_1000_files_preview_execute_and_undo() {
    let dir = tempdir().unwrap();
    let count = 1000usize;
    let mut files = Vec::with_capacity(count);
    for i in 0..count {
        let p = dir.path().join(format!("旧文件_{i:04}.txt"));
        fs::write(&p, format!("payload-{i}").as_bytes()).unwrap();
        files.push(p.to_string_lossy().into_owned());
    }

    let rules = vec![
        RenameRule::ReplaceText {
            find: "旧文件".to_string(),
            replace: "新文档".to_string(),
            case_sensitive: true,
        },
        RenameRule::InsertNumber {
            prefix: "_#".to_string(),
            start: 1,
            step: 1,
            digits: 4,
            position: "后缀".to_string(),
        },
    ];

    let engine = RenameEngine::new();
    let store = RenameUndoStore::new();
    let guard = unguarded();

    let preview = engine.preview_batch(&files, &rules, &guard).unwrap();
    assert_eq!(preview.len(), count);
    assert_eq!(preview[0].new, "新文档_0000_#0001.txt");
    assert_eq!(preview[999].new, "新文档_0999_#1000.txt");

    let exec = engine
        .execute_rename_with_undo(&files, &rules, "overwrite", None, &guard, &store)
        .unwrap();
    assert_eq!(exec.total, count);
    assert_eq!(exec.successful, count);
    assert_eq!(exec.unchanged, 0);
    assert_eq!(exec.failed, 0);
    assert!(exec.errors.is_empty());

    let token = exec.undo_token.expect("expected undo token for 1000 files");
    assert!(Path::new(&exec.operations[0].new_path).exists());
    assert!(Path::new(&exec.operations[999].new_path).exists());

    let undo = store.undo(&token);
    assert_eq!(undo.restored.len(), count);
    assert!(undo.failed.is_empty());
    assert!(!store.contains_token(&token));
    assert_eq!(fs::read(&files[0]).unwrap(), b"payload-0");
    assert_eq!(fs::read(&files[999]).unwrap(), b"payload-999");
}

#[test]
fn encrypted_pdf_smart_title_never_produces_garbled_ciphertext() {
    use lopdf::{dictionary, Document, Object, StringFormat};

    let dir = tempdir().unwrap();
    let locked_pdf = dir.path().join("locked.pdf");

    // Create a PDF with an /Encrypt dictionary and garbled ciphertext bytes in /Info /Title.
    let mut doc = Document::with_version("1.7");
    let root = doc.new_object_id();
    let page = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => root,
        "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
    });
    doc.objects.insert(
        root,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Count" => 1,
            "Kids" => vec![page.into()],
        }),
    );
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => root });
    let info = doc.add_object(dictionary! {
        "Title" => Object::String(vec![0x8A, 0xF3, 0x41, 0xE2, 0x99, 0x55], StringFormat::Literal),
    });
    let encrypt = doc.add_object(dictionary! {
        "Filter" => "Standard",
        "V" => 2,
        "R" => 3,
        "Length" => 128,
        "P" => -4,
        "O" => Object::String(vec![0x11; 32], StringFormat::Literal),
        "U" => Object::String(vec![0x22; 32], StringFormat::Literal),
    });
    doc.trailer.set("Root", catalog);
    doc.trailer.set("Info", info);
    doc.trailer.set("Encrypt", encrypt);
    doc.trailer.set(
        "ID",
        vec![
            Object::String(vec![0xAA; 16], StringFormat::Hexadecimal),
            Object::String(vec![0xBB; 16], StringFormat::Hexadecimal),
        ],
    );
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    fs::write(&locked_pdf, bytes).unwrap();

    let engine = RenameEngine::new();
    let guard = unguarded();
    let rule = RenameRule::SmartRecognize {
        mode: "content_title".to_string(),
        position: "覆盖原名".to_string(),
        index: 1,
    };
    let preview = engine
        .preview_batch(
            &[locked_pdf.to_string_lossy().into_owned()],
            std::slice::from_ref(&rule),
            &guard,
        )
        .unwrap();
    // Password-locked PDF cannot be decrypted with "", so filename stays intact instead of garbled.
    assert_eq!(preview[0].new, "locked.pdf");

    // When a PDFium-style title extractor hook supplies a decrypted title, RenameEngine uses it.
    let hooked = RenameEngine::new()
        .with_pdf_title_extractor(std::sync::Arc::new(|_, _| Some("年度财务报告".to_string())));
    let preview_hooked = hooked
        .preview_batch(
            &[locked_pdf.to_string_lossy().into_owned()],
            &[rule],
            &guard,
        )
        .unwrap();
    assert_eq!(preview_hooked[0].new, "年度财务报告.pdf");
}

#[test]
fn invoice_parser_supports_8_and_20_digits_boundaries_leading_zeros_and_all_positions() {
    // 1. 20-digit digital invoices with shared 8-digit prefix must NOT collide.
    assert_eq!(
        parse_invoice_info_from_text("开票日期：2026年12月03日\n发票号码：12345678000000000001"),
        "2026-12-03_12345678000000000001"
    );
    assert_eq!(
        parse_invoice_info_from_text("开票日期: 2026-12-03\n发票号码:\n 12345678000000000002"),
        "2026-12-03_12345678000000000002"
    );
    // 2. Leading zeros preserved verbatim for both 8-digit and 20-digit invoice numbers.
    assert_eq!(
        parse_invoice_info_from_text("发 票 号 码 ： 00045678  发票代码：011002300001"),
        "00045678_0001"
    );
    assert_eq!(
        parse_invoice_info_from_text("发票号码：00001234567890123456"),
        "00001234567890123456"
    );
    // 3. Invalid lengths (7, 9, 19, 21 digits), decimal amounts, hyphenated strings, and tax IDs must be rejected (never truncated).
    assert_eq!(parse_invoice_info_from_text("发票号码：1234567"), "");
    assert_eq!(parse_invoice_info_from_text("发票号码：123456789"), "");
    assert_eq!(
        parse_invoice_info_from_text("发票号码：1234567890123456789"),
        ""
    );
    assert_eq!(
        parse_invoice_info_from_text("发票号码：123456789012345678901"),
        ""
    );
    assert_eq!(
        parse_invoice_info_from_text("发票号码：12345678.00 金额：¥12345678"),
        ""
    );
    assert_eq!(
        parse_invoice_info_from_text(
            "发票号码：91310000MA1K234567 纳税人识别号：913100001234567890"
        ),
        ""
    );
    assert_eq!(parse_invoice_info_from_text("发票号码：20261203-01"), "");
    // 4. First invalid occurrence after a stray label does not block a later valid 20-digit number.
    assert_eq!(
        parse_invoice_info_from_text("发票号码：123456789\n正式发票号码：00241120000000998877"),
        "00241120000000998877"
    );

    // 5. End-to-end preview, in-place execute (no false collision!), and undo for two 20-digit PDFs + all 4 positions.
    let dir = tempdir().unwrap();
    let p1 = dir.path().join("inv1.pdf");
    let p2 = dir.path().join("inv2.pdf");
    fs::write(&p1, b"%PDF-1.7\n% 12345678000000000001\n").unwrap();
    fs::write(&p2, b"%PDF-1.7\n% 12345678000000000002\n").unwrap();

    let extractor: PdfTextExtractor = Arc::new(|path, _| {
        if path.ends_with("inv1.pdf") {
            Some("开票日期：2026-12-03\n发票号码：12345678000000000001".to_string())
        } else {
            Some("开票日期：2026-12-03\n发票号码：12345678000000000002".to_string())
        }
    });
    let engine = RenameEngine::new().with_pdf_text_extractor(extractor);
    let guard = unguarded();
    let files = vec![
        p1.to_string_lossy().into_owned(),
        p2.to_string_lossy().into_owned(),
    ];

    for (pos, idx, exp1) in [
        ("覆盖原名", 1, "2026-12-03_12345678000000000001.pdf"),
        ("首位", 1, "2026-12-03_12345678000000000001inv1.pdf"),
        ("末位", 1, "inv12026-12-03_12345678000000000001.pdf"),
        ("指定位置", 2, "i2026-12-03_12345678000000000001nv1.pdf"),
    ] {
        let rule = RenameRule::SmartRecognize {
            mode: "invoice_info".to_string(),
            position: pos.to_string(),
            index: idx,
        };
        let preview = engine.preview_batch(&files, &[rule], &guard).unwrap();
        assert_eq!(preview[0].new, exp1, "position={pos}");
    }

    let overwrite_rule = RenameRule::SmartRecognize {
        mode: "invoice_info".to_string(),
        position: "覆盖原名".to_string(),
        index: 1,
    };
    let preview = engine
        .preview_batch(&files, std::slice::from_ref(&overwrite_rule), &guard)
        .unwrap();
    assert_eq!(preview[0].new, "2026-12-03_12345678000000000001.pdf");
    assert_eq!(preview[1].new, "2026-12-03_12345678000000000002.pdf");

    let store = RenameUndoStore::new();
    let res = engine
        .execute_rename_with_undo(&files, &[overwrite_rule], "overwrite", None, &guard, &store)
        .unwrap();
    assert_eq!(res.successful, 2);
    assert_eq!(res.failed, 0);
    assert!(dir
        .path()
        .join("2026-12-03_12345678000000000001.pdf")
        .is_file());
    assert!(dir
        .path()
        .join("2026-12-03_12345678000000000002.pdf")
        .is_file());
    let undo = store.undo(res.undo_token.as_deref().unwrap());
    assert_eq!(undo.restored.len(), 2);
    assert!(p1.is_file() && p2.is_file());
}

#[test]
fn pdf_smart_title_prefers_metadata_and_falls_back_to_first_meaningful_body_line() {
    use lopdf::{dictionary, Document, Object, Stream, StringFormat};

    let dir = tempdir().unwrap();
    let make_text_pdf = |path: &Path, title: Option<&str>, body_text: Option<&str>| {
        let mut doc = Document::with_version("1.7");
        let root = doc.new_object_id();
        let font = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        });
        let mut page_dict = dictionary! {
            "Type" => "Page",
            "Parent" => root,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
        };
        if let Some(txt) = body_text {
            let stream_content = format!("BT /F1 18 Tf 50 750 Td ({txt}) Tj ET");
            let c = doc.add_object(Stream::new(dictionary! {}, stream_content.into_bytes()));
            page_dict.set("Contents", c);
        }
        let page = doc.add_object(page_dict);
        doc.objects.insert(
            root,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Count" => 1,
                "Kids" => vec![page.into()],
            }),
        );
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => root });
        doc.trailer.set("Root", catalog);
        if let Some(t) = title {
            let info = doc.add_object(dictionary! {
                "Title" => Object::String(t.as_bytes().to_vec(), StringFormat::Literal),
            });
            doc.trailer.set("Info", info);
        }
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        fs::write(path, bytes).unwrap();
    };

    let with_meta = dir.path().join("with_meta.pdf");
    let untitled = dir.path().join("untitled.pdf");
    let blank_meta = dir.path().join("blank_meta.pdf");
    let chinese_body = dir.path().join("chinese_body.pdf");
    let scan_only = dir.path().join("scan_only.pdf");
    let reserved_body = dir.path().join("reserved.pdf");

    make_text_pdf(&with_meta, Some("Metadata Wins"), Some("Body Line Ignored"));
    make_text_pdf(&untitled, None, Some("Project Milestone Report"));
    make_text_pdf(
        &blank_meta,
        Some("   ...   "),
        Some("Recovered After Blank Title"),
    );
    make_text_pdf(&chinese_body, None, None);
    make_text_pdf(&scan_only, None, None);
    make_text_pdf(&reserved_body, None, Some("CON"));

    let guard = unguarded();
    let rule = RenameRule::SmartRecognize {
        mode: "content_title".to_string(),
        position: "覆盖原名".to_string(),
        index: 1,
    };

    // Pure lopdf fallback path (without PDFium hooks): metadata wins, untitled & blank_meta fall back to body first line, scan_only keeps original name, Windows reserved name is escaped.
    let plain_engine = RenameEngine::new();
    let paths_plain = vec![
        with_meta.to_string_lossy().into_owned(),
        untitled.to_string_lossy().into_owned(),
        blank_meta.to_string_lossy().into_owned(),
        scan_only.to_string_lossy().into_owned(),
        reserved_body.to_string_lossy().into_owned(),
    ];
    let out_plain = plain_engine
        .preview_batch(&paths_plain, std::slice::from_ref(&rule), &guard)
        .unwrap();
    assert_eq!(out_plain[0].new, "Metadata Wins.pdf");
    assert_eq!(out_plain[1].new, "Project Milestone Report.pdf");
    assert_eq!(out_plain[2].new, "Recovered After Blank Title.pdf");
    assert_eq!(out_plain[3].new, "scan_only.pdf");
    assert_eq!(out_plain[4].new, "_CON.pdf");

    // Hooked PDFium path: Chinese first line with leading blanks, control chars, and invalid filename chars.
    let hooked_engine = RenameEngine::new()
        .with_pdf_title_extractor(Arc::new(|_, _| None))
        .with_pdf_text_extractor(Arc::new(|path, _| {
            if path.ends_with("chinese_body.pdf") {
                Some("\r\n   \t\n---\n\u{FEFF}2026年度\x07工作总结: Q4/报告?\n第二行".to_string())
            } else {
                Some(String::new())
            }
        }));
    let out_cn = hooked_engine
        .preview_batch(
            &[
                chinese_body.to_string_lossy().into_owned(),
                scan_only.to_string_lossy().into_owned(),
            ],
            &[rule],
            &guard,
        )
        .unwrap();
    assert_eq!(out_cn[0].new, "2026年度工作总结_ Q4_报告_.pdf");
    assert_eq!(out_cn[1].new, "scan_only.pdf");
}

#[test]
fn invoice_parser_handles_grouped_numbers_real_calendar_dates_and_collisions() {
    // 1. Spaced, newline-wrapped, and 4-digit grouped 20-digit invoice numbers with leading zeros.
    assert_eq!(
        parse_invoice_info_from_text("发票号码：00540931 012345678941"),
        "00540931012345678941"
    );
    assert_eq!(
        parse_invoice_info_from_text("发票号码：00540931\n012345678941"),
        "00540931012345678941"
    );
    assert_eq!(
        parse_invoice_info_from_text("发票号码：00540931\r\n012345678942"),
        "00540931012345678942"
    );
    assert_eq!(
        parse_invoice_info_from_text("发票号码：0054 0931 0123 4567 8941"),
        "00540931012345678941"
    );
    assert_eq!(
        parse_invoice_info_from_text("发票号码：\n0054 0931\n0123 4567 8941"),
        "00540931012345678941"
    );
    assert_eq!(
        parse_invoice_info_from_text("发票号码：0054 0931"),
        "00540931"
    );

    // 2. Must NEVER bridge across labels, blank lines, dates, decimal amounts, or tax IDs.
    assert_eq!(
        parse_invoice_info_from_text("发票号码：00540931\n发票代码：011002345678"),
        "00540931_5678"
    );
    assert_eq!(
        parse_invoice_info_from_text("发票号码：00540931 发票代码：011002345678"),
        "00540931_5678"
    );
    assert_eq!(
        parse_invoice_info_from_text("发票号码：00540931 2026-05-06"),
        "00540931"
    );
    assert_eq!(
        parse_invoice_info_from_text("发票号码：00540931 2026年05月06日"),
        "00540931"
    );
    assert_eq!(
        parse_invoice_info_from_text("发票号码：00540931 1280.50"),
        "00540931"
    );
    assert_eq!(
        parse_invoice_info_from_text("发票号码：00540931\n\n012345678941"),
        "00540931"
    );
    assert_eq!(
        parse_invoice_info_from_text("发票号码：\n发票代码：011002345678"),
        "5678"
    );
    assert_eq!(
        parse_invoice_info_from_text("纳税人识别号：913100001234567890\n金额：12345678.00"),
        ""
    );

    // 3. Ambiguous / invalid grouped lengths must be rejected instead of truncated to 8 or 20 digits.
    assert_eq!(parse_invoice_info_from_text("发票号码：00540931 0123"), "");
    assert_eq!(
        parse_invoice_info_from_text("发票号码：0054 0931 0123 4567"),
        ""
    );
    assert_eq!(
        parse_invoice_info_from_text("发票号码：00540931 0123456789412"),
        ""
    );
    assert_eq!(
        parse_invoice_info_from_text("发票号码：0054 0931 0123 4567 8941 0000"),
        ""
    );
    assert_eq!(
        parse_invoice_info_from_text("发票号码：00540931 012345678941X"),
        ""
    );

    // 4. Real Gregorian calendar validation: leap years pass, impossible dates skip date while keeping number/code.
    assert_eq!(
        parse_invoice_info_from_text("开票日期：2024年02月29日\n发票号码：00540931 012345678941"),
        "2024-02-29_00540931012345678941"
    );
    assert_eq!(
        parse_invoice_info_from_text("开票日期：2000-02-29\n发票号码：00001234"),
        "2000-02-29_00001234"
    );
    assert_eq!(
        parse_invoice_info_from_text("开票日期：2025年02月29日\n发票号码：87654321"),
        "87654321"
    );
    assert_eq!(
        parse_invoice_info_from_text(
            "开票日期：2026年04月31日\n发票号码：00001234\n发票代码：011002309876"
        ),
        "00001234_9876"
    );
    assert_eq!(
        parse_invoice_info_from_text("开票日期：1900-02-29\n发票号码：00001234"),
        "00001234"
    );
    assert_eq!(
        parse_invoice_info_from_text("开票日期：2026年04月30日\n发票号码：00001234"),
        "2026-04-30_00001234"
    );

    // 5. End-to-end distinct grouped pair (all 4 insert positions + in-place execute + undo) + real collision block.
    let dir = tempdir().unwrap();
    let f1 = dir.path().join("split-41.pdf");
    let f2 = dir.path().join("split-42.pdf");
    let f1_dup = dir.path().join("split-41-dup.pdf");
    fs::write(&f1, b"%PDF-1.7\n% split-41\n").unwrap();
    fs::write(&f2, b"%PDF-1.7\n% split-42\n").unwrap();
    fs::write(&f1_dup, b"%PDF-1.7\n% split-41-dup\n").unwrap();

    let extractor: PdfTextExtractor = Arc::new(|path, _| {
        if path.ends_with("split-42.pdf") {
            Some("发票号码：00540931\r\n012345678942".to_string())
        } else {
            Some("发票号码：00540931 012345678941".to_string())
        }
    });
    let engine = RenameEngine::new().with_pdf_text_extractor(extractor);
    let guard = unguarded();
    let pair = vec![
        f1.to_string_lossy().into_owned(),
        f2.to_string_lossy().into_owned(),
    ];

    for (pos, idx, exp1) in [
        ("覆盖原名", 1, "00540931012345678941.pdf"),
        ("首位", 1, "00540931012345678941split-41.pdf"),
        ("末位", 1, "split-4100540931012345678941.pdf"),
        ("指定位置", 2, "s00540931012345678941plit-41.pdf"),
    ] {
        let rule = RenameRule::SmartRecognize {
            mode: "invoice_info".to_string(),
            position: pos.to_string(),
            index: idx,
        };
        let preview = engine.preview_batch(&pair, &[rule], &guard).unwrap();
        assert_eq!(preview[0].new, exp1, "position={pos}");
    }

    let overwrite = RenameRule::SmartRecognize {
        mode: "invoice_info".to_string(),
        position: "覆盖原名".to_string(),
        index: 1,
    };
    let store = RenameUndoStore::new();
    let res = engine
        .execute_rename_with_undo(
            &pair,
            std::slice::from_ref(&overwrite),
            "overwrite",
            None,
            &guard,
            &store,
        )
        .unwrap();
    assert_eq!((res.successful, res.failed), (2, 0));
    assert!(dir.path().join("00540931012345678941.pdf").is_file());
    assert!(dir.path().join("00540931012345678942.pdf").is_file());
    let undo = store.undo(res.undo_token.as_deref().unwrap());
    assert_eq!(undo.restored.len(), 2);
    assert!(f1.is_file() && f2.is_file());

    // True collision: two files resolving to the exact same 20-digit number must be rejected in-place.
    let dup_pair = vec![
        f1.to_string_lossy().into_owned(),
        f1_dup.to_string_lossy().into_owned(),
    ];
    let blocked = engine
        .execute_rename_with_undo(&dup_pair, &[overwrite], "overwrite", None, &guard, &store)
        .unwrap();
    assert_eq!((blocked.successful, blocked.failed), (0, 2));
    assert!(blocked.errors[0].contains("多个文件"));
    assert!(f1.is_file() && f1_dup.is_file());
}
