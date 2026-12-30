use filekit_core::DesktopError;
use filekit_security::{InputGuard, MAX_INPUT_PDF_FILE_SIZE};
use regex::{NoExpand, Regex, RegexBuilder};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::collections::HashSet;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, OnceLock};

/// Optional pluggable PDF text extractor hook (e.g. PDFium-backed extractor from `filekit-pdf`).
/// Receives `(filepath, verified_pdf_bytes)` and returns `Some(first_page_text)` if extracted.
pub type PdfTextExtractor = Arc<dyn Fn(&str, &[u8]) -> Option<String> + Send + Sync>;

/// Optional pluggable PDF document title extractor hook (e.g. PDFium-backed metadata reader).
/// Receives `(filepath, verified_pdf_bytes)` and returns `Some(title)` if extracted.
pub type PdfTitleExtractor = Arc<dyn Fn(&str, &[u8]) -> Option<String> + Send + Sync>;

fn re_whitespace_multi() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s+").expect("valid whitespace regex"))
}

fn re_invalid_chars() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"[<>:"/\\|?*\x00-\x1F]"#).expect("valid invalid-chars regex"))
}

fn re_invoice_no_label() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"发[ \t\u{3000}\u{00A0}]*票[ \t\u{3000}\u{00A0}]*号[ \t\u{3000}\u{00A0}]*码[ \t\u{3000}\u{00A0}]*[:：]?",
        )
        .expect("valid invoice number label regex")
    })
}

fn re_invoice_code() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"发[ \t\u{3000}\u{00A0}]*票[ \t\u{3000}\u{00A0}]*代[ \t\u{3000}\u{00A0}]*码[ \t\u{3000}\u{00A0}]*[:：]?[ \t\u{3000}\u{00A0}]*(?:\r?\n[ \t\u{3000}\u{00A0}]*)?([0-9]+)",
        )
        .expect("valid invoice code regex")
    })
}

fn re_invoice_date() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"开[ \t\u{3000}\u{00A0}]*票[ \t\u{3000}\u{00A0}]*日[ \t\u{3000}\u{00A0}]*期[ \t\u{3000}\u{00A0}]*[:：]?[ \t\u{3000}\u{00A0}]*(?:\r?\n[ \t\u{3000}\u{00A0}]*)?([0-9]{4}[ \t\u{3000}\u{00A0}]*[-年/.][ \t\u{3000}\u{00A0}]*[0-9]{1,2}[ \t\u{3000}\u{00A0}]*[-月/.][ \t\u{3000}\u{00A0}]*[0-9]{1,2})",
        )
        .expect("valid invoice date regex")
    })
}

fn re_range() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*([0-9]+)\s*(?:-\s*([0-9]+)\s*)?$").expect("valid range regex")
    })
}

/// Split the last extension, preserving leading dots and dotted directories.
///
/// Key behaviors matched:
/// - Leading dots alone are not extensions: `".bashrc"` -> `(".bashrc", "")`
/// - Multiple dots split at the last dot: `"a.b.txt"` -> `("a.b", ".txt")`
/// - Trailing dot is an extension: `"foo."` -> `("foo", ".")`
/// - All dots have no extension: `"..."` -> `("...", "")`
pub fn split_ext(path: &str) -> (&str, &str) {
    let bytes = path.as_bytes();
    let mut sep_index: Option<usize> = None;
    for (i, &b) in bytes.iter().enumerate().rev() {
        if b == b'/' || b == b'\\' {
            sep_index = Some(i);
            break;
        }
    }
    let filename_start = sep_index.map_or(0, |idx| idx + 1);

    let mut dot_index: Option<usize> = None;
    for i in (filename_start..bytes.len()).rev() {
        if bytes[i] == b'.' {
            dot_index = Some(i);
            break;
        }
    }

    if let Some(dot) = dot_index {
        let mut cursor = filename_start;
        while cursor < dot {
            if bytes[cursor] != b'.' {
                return (&path[..dot], &path[dot..]);
            }
            cursor += 1;
        }
    }

    (path, "")
}

/// Parse an integer safely from JSON numbers, numeric strings, or booleans, falling back to `default`.
pub fn safe_int(value: Option<&Value>, default: i64) -> i64 {
    match value {
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                i
            } else if let Some(u) = n.as_u64() {
                i64::try_from(u).unwrap_or(i64::MAX)
            } else if let Some(f) = n.as_f64() {
                if f.is_finite() {
                    f as i64
                } else {
                    default
                }
            } else {
                default
            }
        }
        Some(Value::String(s)) => s.trim().parse::<i64>().unwrap_or(default),
        Some(Value::Bool(b)) => i64::from(*b),
        _ => default,
    }
}

fn safe_string(value: Option<&Value>, default: &str) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => default.to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => {
            if *b {
                "True".to_string()
            } else {
                "False".to_string()
            }
        }
        Some(other) => other.to_string(),
    }
}

fn safe_bool(value: Option<&Value>, default: bool) -> bool {
    match value {
        None => default,
        Some(Value::Bool(b)) => *b,
        Some(Value::Null) => false,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

fn safe_string_vec(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| v.as_str().map(ToOwned::to_owned))
            .collect(),
        _ => Vec::new(),
    }
}

/// Supported rename rule operation types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RenameOperation {
    InsertText,
    InsertNumber,
    DeleteChars,
    ReplaceText,
    ChangeExtension,
    UniformName,
    SmartRecognize,
    KeepChars,
}

/// A single rename rule applied sequentially in `RenameEngine`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenameRule {
    InsertText {
        text: String,
        position: String,
        index: i64,
    },
    InsertNumber {
        prefix: String,
        start: i64,
        step: i64,
        digits: i64,
        position: String,
    },
    DeleteChars {
        delete_type: String,
        chars: String,
        count: i64,
        targets: Vec<String>,
        custom_chars: String,
    },
    ReplaceText {
        find: String,
        replace: String,
        case_sensitive: bool,
    },
    ChangeExtension {
        new_ext: String,
    },
    UniformName {
        base_name: String,
    },
    SmartRecognize {
        mode: String,
        position: String,
        index: i64,
    },
    KeepChars {
        mode: String,
        chars: String,
        range: String,
        direction: String,
    },
    /// Preserve unrecognized rules as no-ops for older saved presets.
    Unknown,
}

impl RenameRule {
    /// Read a saved rule with defaults for omitted or malformed numeric fields.
    pub fn from_json_value(value: &Value) -> Self {
        let Some(map) = value.as_object() else {
            return Self::Unknown;
        };
        let raw_type = map
            .get("type")
            .and_then(|v| match v {
                Value::Null => None,
                Value::String(s) => Some(s.trim().to_string()),
                other => Some(other.to_string().trim().to_string()),
            })
            .unwrap_or_default();

        match raw_type.as_str() {
            "insert_text" => Self::InsertText {
                text: safe_string(map.get("text"), ""),
                position: safe_string(map.get("position"), "后缀"),
                index: safe_int(map.get("index"), 1),
            },
            "insert_number" => Self::InsertNumber {
                prefix: safe_string(map.get("prefix"), ""),
                start: safe_int(map.get("start"), 1),
                step: safe_int(map.get("step"), 1),
                digits: safe_int(map.get("digits"), 3),
                position: safe_string(map.get("position"), "后缀"),
            },
            "delete_chars" => Self::DeleteChars {
                delete_type: safe_string(map.get("delete_type"), ""),
                chars: safe_string(map.get("chars"), ""),
                count: safe_int(map.get("count"), 1),
                targets: safe_string_vec(map.get("targets")),
                custom_chars: safe_string(map.get("custom_chars"), ""),
            },
            "replace_text" => Self::ReplaceText {
                find: safe_string(map.get("find"), ""),
                replace: safe_string(map.get("replace"), ""),
                case_sensitive: safe_bool(map.get("case_sensitive"), true),
            },
            "change_extension" => Self::ChangeExtension {
                new_ext: safe_string(map.get("new_ext"), ""),
            },
            "uniform_name" => Self::UniformName {
                base_name: safe_string(map.get("base_name"), ""),
            },
            "smart_recognize" => {
                let raw_index = map.get("index");
                // Existing presets use zero as the default index (one).
                let index = match raw_index {
                    Some(Value::Null) | None => 1,
                    Some(Value::String(s)) if s.is_empty() => 1,
                    Some(Value::Number(n)) if n.as_i64() == Some(0) => 1,
                    other => safe_int(other, 1),
                };
                Self::SmartRecognize {
                    mode: safe_string(map.get("mode"), "content_title"),
                    position: safe_string(map.get("position"), "覆盖原名"),
                    index,
                }
            }
            "keep_chars" => Self::KeepChars {
                mode: safe_string(map.get("mode"), "range"),
                chars: safe_string(map.get("chars"), ""),
                range: safe_string(map.get("range"), ""),
                direction: safe_string(map.get("direction"), "从右往左"),
            },
            _ => Self::Unknown,
        }
    }

    /// Skip non-object entries in a saved rule list.
    pub fn parse_rules(values: &[Value]) -> Vec<Self> {
        values
            .iter()
            .filter(|v| v.is_object())
            .map(Self::from_json_value)
            .collect()
    }

    /// Return the operation enum variant, or `None` for `RenameRule::Unknown`.
    pub fn operation(&self) -> Option<RenameOperation> {
        match self {
            Self::InsertText { .. } => Some(RenameOperation::InsertText),
            Self::InsertNumber { .. } => Some(RenameOperation::InsertNumber),
            Self::DeleteChars { .. } => Some(RenameOperation::DeleteChars),
            Self::ReplaceText { .. } => Some(RenameOperation::ReplaceText),
            Self::ChangeExtension { .. } => Some(RenameOperation::ChangeExtension),
            Self::UniformName { .. } => Some(RenameOperation::UniformName),
            Self::SmartRecognize { .. } => Some(RenameOperation::SmartRecognize),
            Self::KeepChars { .. } => Some(RenameOperation::KeepChars),
            Self::Unknown => None,
        }
    }

    /// Apply this single rule to `filename`.
    pub fn apply(
        &self,
        filename: &str,
        file_index: usize,
        filepath: Option<&str>,
        guard: &InputGuard,
        pdf_text_extractor: Option<&PdfTextExtractor>,
    ) -> Result<String, DesktopError> {
        let compiled = CompiledRule::compile(self);
        compiled.apply(
            filename,
            file_index,
            filepath,
            guard,
            pdf_text_extractor,
            None,
        )
    }
}

impl<'de> Deserialize<'de> for RenameRule {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        Ok(Self::from_json_value(&value))
    }
}

impl Serialize for RenameRule {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::InsertText {
                text,
                position,
                index,
            } => {
                let mut map = serializer.serialize_map(Some(4))?;
                map.serialize_entry("type", "insert_text")?;
                map.serialize_entry("text", text)?;
                map.serialize_entry("position", position)?;
                map.serialize_entry("index", index)?;
                map.end()
            }
            Self::InsertNumber {
                prefix,
                start,
                step,
                digits,
                position,
            } => {
                let mut map = serializer.serialize_map(Some(6))?;
                map.serialize_entry("type", "insert_number")?;
                map.serialize_entry("prefix", prefix)?;
                map.serialize_entry("start", start)?;
                map.serialize_entry("step", step)?;
                map.serialize_entry("digits", digits)?;
                map.serialize_entry("position", position)?;
                map.end()
            }
            Self::DeleteChars {
                delete_type,
                chars,
                count,
                targets,
                custom_chars,
            } => {
                let mut map = serializer.serialize_map(Some(6))?;
                map.serialize_entry("type", "delete_chars")?;
                map.serialize_entry("delete_type", delete_type)?;
                map.serialize_entry("chars", chars)?;
                map.serialize_entry("count", count)?;
                map.serialize_entry("targets", targets)?;
                map.serialize_entry("custom_chars", custom_chars)?;
                map.end()
            }
            Self::ReplaceText {
                find,
                replace,
                case_sensitive,
            } => {
                let mut map = serializer.serialize_map(Some(4))?;
                map.serialize_entry("type", "replace_text")?;
                map.serialize_entry("find", find)?;
                map.serialize_entry("replace", replace)?;
                map.serialize_entry("case_sensitive", case_sensitive)?;
                map.end()
            }
            Self::ChangeExtension { new_ext } => {
                let mut map = serializer.serialize_map(Some(2))?;
                map.serialize_entry("type", "change_extension")?;
                map.serialize_entry("new_ext", new_ext)?;
                map.end()
            }
            Self::UniformName { base_name } => {
                let mut map = serializer.serialize_map(Some(2))?;
                map.serialize_entry("type", "uniform_name")?;
                map.serialize_entry("base_name", base_name)?;
                map.end()
            }
            Self::SmartRecognize {
                mode,
                position,
                index,
            } => {
                let mut map = serializer.serialize_map(Some(4))?;
                map.serialize_entry("type", "smart_recognize")?;
                map.serialize_entry("mode", mode)?;
                map.serialize_entry("position", position)?;
                map.serialize_entry("index", index)?;
                map.end()
            }
            Self::KeepChars {
                mode,
                chars,
                range,
                direction,
            } => {
                let mut map = serializer.serialize_map(Some(5))?;
                map.serialize_entry("type", "keep_chars")?;
                map.serialize_entry("mode", mode)?;
                map.serialize_entry("chars", chars)?;
                map.serialize_entry("range", range)?;
                map.serialize_entry("direction", direction)?;
                map.end()
            }
            Self::Unknown => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("type", "")?;
                map.end()
            }
        }
    }
}

/// Precompiled representation of a `RenameRule` for fast batch execution (avoids per-file
/// regex compilation and target set lookups over 10,000+ file batches).
pub(crate) enum CompiledRule<'a> {
    InsertText {
        text: &'a str,
        position: &'a str,
        index: i64,
    },
    InsertNumber {
        prefix: &'a str,
        start: i64,
        step: i64,
        digits: i64,
        position: &'a str,
    },
    DeleteSpecified {
        chars: &'a str,
    },
    DeletePrefix {
        count: i64,
    },
    DeleteSuffix {
        count: i64,
    },
    DeletePatterns {
        letters: bool,
        digits: bool,
        chinese: bool,
        symbols: bool,
        custom_chars: Option<HashSet<char>>,
    },
    ReplaceCaseSensitive {
        find: &'a str,
        replace: &'a str,
    },
    ReplaceCaseInsensitive {
        regex: Option<Regex>,
        replace: &'a str,
    },
    ChangeExtension {
        formatted_ext: Option<String>,
    },
    UniformName {
        trimmed_base: &'a str,
    },
    SmartRecognize {
        mode: &'a str,
        position: &'a str,
        index: i64,
    },
    KeepSpecified {
        allowed: Option<HashSet<char>>,
    },
    KeepRange {
        parsed_range: Option<(usize, usize)>,
        right_to_left: bool,
    },
    NoOp,
}

impl<'a> CompiledRule<'a> {
    pub(crate) fn compile(rule: &'a RenameRule) -> Self {
        match rule {
            RenameRule::InsertText {
                text,
                position,
                index,
            } => Self::InsertText {
                text,
                position,
                index: *index,
            },
            RenameRule::InsertNumber {
                prefix,
                start,
                step,
                digits,
                position,
            } => Self::InsertNumber {
                prefix,
                start: *start,
                step: *step,
                digits: *digits,
                position,
            },
            RenameRule::DeleteChars {
                delete_type,
                chars,
                count,
                targets,
                custom_chars,
            } => match delete_type.as_str() {
                "删除指定字符" => Self::DeleteSpecified { chars },
                "删除前N个字符" => Self::DeletePrefix { count: *count },
                "删除后N个字符" => Self::DeleteSuffix { count: *count },
                "delete_patterns" => {
                    let letters = targets.iter().any(|t| t == "letters");
                    let digits = targets.iter().any(|t| t == "digits");
                    let chinese = targets.iter().any(|t| t == "chinese");
                    let symbols = targets.iter().any(|t| t == "symbols");
                    let custom_set = if custom_chars.is_empty() {
                        None
                    } else {
                        Some(custom_chars.chars().collect())
                    };
                    Self::DeletePatterns {
                        letters,
                        digits,
                        chinese,
                        symbols,
                        custom_chars: custom_set,
                    }
                }
                _ => Self::NoOp,
            },
            RenameRule::ReplaceText {
                find,
                replace,
                case_sensitive,
            } => {
                if find.is_empty() {
                    Self::NoOp
                } else if *case_sensitive {
                    Self::ReplaceCaseSensitive { find, replace }
                } else {
                    let regex = RegexBuilder::new(&regex::escape(find))
                        .case_insensitive(true)
                        .build()
                        .ok();
                    Self::ReplaceCaseInsensitive { regex, replace }
                }
            }
            RenameRule::ChangeExtension { new_ext } => {
                let formatted_ext = if new_ext.is_empty() {
                    None
                } else if new_ext.starts_with('.') {
                    Some(new_ext.clone())
                } else {
                    Some(format!(".{new_ext}"))
                };
                Self::ChangeExtension { formatted_ext }
            }
            RenameRule::UniformName { base_name } => Self::UniformName {
                trimmed_base: base_name.trim(),
            },
            RenameRule::SmartRecognize {
                mode,
                position,
                index,
            } => Self::SmartRecognize {
                mode,
                position,
                index: *index,
            },
            RenameRule::KeepChars {
                mode,
                chars,
                range,
                direction,
            } => {
                if mode == "specified" {
                    let allowed = if chars.is_empty() {
                        None
                    } else {
                        Some(chars.chars().collect())
                    };
                    Self::KeepSpecified { allowed }
                } else {
                    let parsed_range = parse_keep_range(range.trim());
                    Self::KeepRange {
                        parsed_range,
                        right_to_left: direction == "从右往左",
                    }
                }
            }
            RenameRule::Unknown => Self::NoOp,
        }
    }

    pub(crate) fn apply(
        &self,
        filename: &str,
        file_index: usize,
        filepath: Option<&str>,
        guard: &InputGuard,
        pdf_text_extractor: Option<&PdfTextExtractor>,
        pdf_title_extractor: Option<&PdfTitleExtractor>,
    ) -> Result<String, DesktopError> {
        if matches!(self, Self::NoOp) {
            return Ok(filename.to_owned());
        }
        let (name, ext) = split_ext(filename);
        match self {
            Self::InsertText {
                text,
                position,
                index,
            } => {
                let mut out = String::with_capacity(filename.len() + text.len());
                match *position {
                    "前缀" => {
                        out.push_str(text);
                        out.push_str(name);
                        out.push_str(ext);
                    }
                    "后缀" => {
                        out.push_str(name);
                        out.push_str(text);
                        out.push_str(ext);
                    }
                    "指定位置" => {
                        let byte_pos = char_index_to_byte_offset(name, index.saturating_sub(1));
                        out.push_str(&name[..byte_pos]);
                        out.push_str(text);
                        out.push_str(&name[byte_pos..]);
                        out.push_str(ext);
                    }
                    _ => {
                        out.push_str(name);
                        out.push_str(ext);
                    }
                }
                Ok(out)
            }
            Self::InsertNumber {
                prefix,
                start,
                step,
                digits,
                position,
            } => {
                if *digits > 255 {
                    return Err(DesktopError::new("INVALID_RULE", "编号位数不能超过 255"));
                }
                let width = (*digits).max(1) as usize;
                let number = (*start as i128)
                    .saturating_add((file_index as i128).saturating_mul(*step as i128));
                let number_str = format!("{number:0width$}");
                let mut out =
                    String::with_capacity(filename.len() + prefix.len() + number_str.len());
                if *position == "前缀" {
                    out.push_str(prefix);
                    out.push_str(&number_str);
                    out.push_str(name);
                    out.push_str(ext);
                } else {
                    out.push_str(name);
                    out.push_str(prefix);
                    out.push_str(&number_str);
                    out.push_str(ext);
                }
                Ok(out)
            }
            Self::DeleteSpecified { chars } => {
                if chars.is_empty() {
                    Ok(filename.to_owned())
                } else {
                    let mut out = name.replace(chars, "");
                    out.push_str(ext);
                    Ok(out)
                }
            }
            Self::DeletePrefix { count } => {
                if *count <= 0 {
                    return Ok(filename.to_owned());
                }
                let skip = *count as usize;
                let byte_start = name
                    .char_indices()
                    .nth(skip)
                    .map_or(name.len(), |(idx, _)| idx);
                let mut out = String::with_capacity((name.len() - byte_start) + ext.len());
                out.push_str(&name[byte_start..]);
                out.push_str(ext);
                Ok(out)
            }
            Self::DeleteSuffix { count } => {
                if *count <= 0 {
                    return Ok(filename.to_owned());
                }
                let drop_n = *count as usize;
                let total_chars = name.chars().count();
                if drop_n >= total_chars {
                    return Ok(ext.to_owned());
                }
                let keep_n = total_chars - drop_n;
                let byte_end = name
                    .char_indices()
                    .nth(keep_n)
                    .map_or(name.len(), |(idx, _)| idx);
                let mut out = String::with_capacity(byte_end + ext.len());
                out.push_str(&name[..byte_end]);
                out.push_str(ext);
                Ok(out)
            }
            Self::DeletePatterns {
                letters,
                digits,
                chinese,
                symbols,
                custom_chars,
            } => {
                if !*letters && !*digits && !*chinese && !*symbols && custom_chars.is_none() {
                    return Ok(filename.to_owned());
                }
                let mut out = String::with_capacity(filename.len());
                for ch in name.chars() {
                    let is_letter = ch.is_ascii_alphabetic();
                    let is_digit = ch.is_ascii_digit();
                    let is_chinese = ('\u{4e00}'..='\u{9fff}').contains(&ch);
                    let is_symbol = !(is_letter || is_digit || is_chinese);
                    let drop = (*letters && is_letter)
                        || (*digits && is_digit)
                        || (*chinese && is_chinese)
                        || (*symbols && is_symbol)
                        || custom_chars.as_ref().is_some_and(|set| set.contains(&ch));
                    if !drop {
                        out.push(ch);
                    }
                }
                out.push_str(ext);
                Ok(out)
            }
            Self::ReplaceCaseSensitive { find, replace } => {
                let mut out = name.replace(find, replace);
                out.push_str(ext);
                Ok(out)
            }
            Self::ReplaceCaseInsensitive { regex, replace } => {
                if let Some(re) = regex {
                    let replaced = re.replace_all(name, NoExpand(replace));
                    let mut out = String::with_capacity(replaced.len() + ext.len());
                    out.push_str(&replaced);
                    out.push_str(ext);
                    Ok(out)
                } else {
                    Ok(filename.to_owned())
                }
            }
            Self::ChangeExtension { formatted_ext } => match formatted_ext {
                Some(new_ext) => {
                    let mut out = String::with_capacity(name.len() + new_ext.len());
                    out.push_str(name);
                    out.push_str(new_ext);
                    Ok(out)
                }
                None => Ok(filename.to_owned()),
            },
            Self::UniformName { trimmed_base } => {
                if trimmed_base.is_empty() {
                    Ok(filename.to_owned())
                } else {
                    let mut out = String::with_capacity(trimmed_base.len() + ext.len());
                    out.push_str(trimmed_base);
                    out.push_str(ext);
                    Ok(out)
                }
            }
            Self::SmartRecognize {
                mode,
                position,
                index,
            } => {
                let recognized_raw = extract_smart_recognized_text(
                    mode,
                    filepath,
                    guard,
                    pdf_text_extractor,
                    pdf_title_extractor,
                );
                let mut recognized = sanitize_filename_component(&recognized_raw, 80);
                if recognized.is_empty() {
                    return Ok(filename.to_owned());
                }
                if *position == "覆盖原名"
                    && filekit_core::path_utils::is_windows_reserved_stem(&recognized)
                {
                    recognized = format!("_{recognized}");
                }
                let mut out = String::with_capacity(filename.len() + recognized.len());
                match *position {
                    "覆盖原名" => {
                        out.push_str(&recognized);
                        out.push_str(ext);
                    }
                    "首位" => {
                        out.push_str(&recognized);
                        out.push_str(name);
                        out.push_str(ext);
                    }
                    "末位" => {
                        out.push_str(name);
                        out.push_str(&recognized);
                        out.push_str(ext);
                    }
                    _ => {
                        let clamped_index = (*index).max(1);
                        let byte_pos = char_index_to_byte_offset(name, clamped_index - 1);
                        out.push_str(&name[..byte_pos]);
                        out.push_str(&recognized);
                        out.push_str(&name[byte_pos..]);
                        out.push_str(ext);
                    }
                }
                Ok(out)
            }
            Self::KeepSpecified { allowed } => {
                let Some(allowed_set) = allowed else {
                    return Ok(filename.to_owned());
                };
                let mut out = String::with_capacity(filename.len());
                for ch in name.chars() {
                    if allowed_set.contains(&ch) {
                        out.push(ch);
                    }
                }
                out.push_str(ext);
                Ok(out)
            }
            Self::KeepRange {
                parsed_range,
                right_to_left,
            } => {
                let Some((start, end)) = *parsed_range else {
                    return Ok(filename.to_owned());
                };
                let mut chars: Vec<char> = name.chars().collect();
                if *right_to_left {
                    chars.reverse();
                }
                let start0 = start.saturating_sub(1).min(chars.len());
                let end0 = end.min(chars.len()).max(start0);
                let slice = &chars[start0..end0];
                let mut out = String::with_capacity(filename.len());
                if *right_to_left {
                    for &ch in slice.iter().rev() {
                        out.push(ch);
                    }
                } else {
                    for &ch in slice {
                        out.push(ch);
                    }
                }
                out.push_str(ext);
                Ok(out)
            }
            Self::NoOp => Ok(filename.to_owned()),
        }
    }
}

fn char_index_to_byte_offset(s: &str, char_index: i64) -> usize {
    if char_index <= 0 {
        return 0;
    }
    let idx = char_index as usize;
    s.char_indices().nth(idx).map_or(s.len(), |(byte, _)| byte)
}

fn parse_keep_range(range_text: &str) -> Option<(usize, usize)> {
    if range_text.is_empty() {
        return None;
    }
    let caps = re_range().captures(range_text)?;
    let mut start = caps.get(1)?.as_str().parse::<usize>().unwrap_or(usize::MAX);
    let mut end = match caps.get(2) {
        Some(m) => m.as_str().parse::<usize>().unwrap_or(usize::MAX),
        None => start,
    };
    if start == 0 {
        start = 1;
    }
    if end == 0 {
        return None;
    }
    if start > end {
        std::mem::swap(&mut start, &mut end);
    }
    Some((start, end))
}

/// Sanitize a recognized text component for safe inclusion in a filename.
/// Mirrors `RenameRule._sanitize_filename_component`.
pub fn sanitize_filename_component(value: &str, max_len: usize) -> String {
    if value.is_empty() {
        return String::new();
    }
    let trimmed = value.trim();
    let collapsed = re_whitespace_multi().replace_all(trimmed, " ");
    let cleaned = re_invalid_chars().replace_all(&collapsed, "_");
    let stripped = cleaned.trim_matches([' ', '.']);
    if stripped.chars().count() > max_len {
        let truncated: String = stripped.chars().take(max_len).collect();
        truncated.trim_end_matches([' ', '.']).to_string()
    } else {
        stripped.to_string()
    }
}

fn is_horiz_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\u{3000}' | '\u{00A0}')
}

/// Consume horizontal whitespace and at most one line break (`\r\n`, `\n`, or `\r`)
/// followed by horizontal whitespace. Returns `None` if a blank line (2+ line breaks)
/// is encountered so grouping never bridges across paragraphs or distinct fields.
fn scan_intra_field_ws(text: &str, start: usize) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut pos = start;
    let mut newlines = 0usize;
    while pos < bytes.len() {
        let ch = text[pos..].chars().next()?;
        if is_horiz_ws(ch) {
            pos += ch.len_utf8();
        } else if ch == '\r' {
            newlines += 1;
            if newlines > 1 {
                return None;
            }
            pos += 1;
            if pos < bytes.len() && bytes[pos] == b'\n' {
                pos += 1;
            }
        } else if ch == '\n' {
            newlines += 1;
            if newlines > 1 {
                return None;
            }
            pos += 1;
        } else {
            break;
        }
    }
    Some((pos, newlines))
}

fn scan_ascii_digits(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let mut pos = start;
    while pos < bytes.len() && bytes[pos].is_ascii_digit() {
        pos += 1;
    }
    pos
}

/// Detect whether the digits ending at `end` are immediately attached to a non-invoice
/// numeric suffix (date separator, decimal fraction, currency, or percentage) so an
/// adjacent date or amount is never merged into a preceding invoice number.
fn is_attached_date_or_amount_suffix(text: &str, end: usize) -> bool {
    let tail = &text[end..];
    let mut chars = tail.chars();
    match chars.next() {
        Some('.' | '-' | '/') => chars.next().is_some_and(|n| n.is_ascii_digit()),
        Some('年' | '月' | '日' | '元' | '%' | '￥' | '¥') => true,
        _ => false,
    }
}

fn has_clean_digit_right_boundary(text: &str, end: usize) -> bool {
    let tail = &text[end..];
    let mut chars = tail.chars();
    match chars.next() {
        None => true,
        Some(c) if c.is_ascii_alphanumeric() => false,
        Some('.' | '-' | '/') => !chars.next().is_some_and(|n| n.is_ascii_digit()),
        Some(_) => true,
    }
}

/// Extract an 8-digit or 20-digit Chinese invoice number immediately following a
/// `发票号码` label, safely merging unambiguous digit groups separated by spaces
/// or at most one line wrap within the same field. Never bridges across labels,
/// blank lines, dates, amounts, or alphanumeric IDs, and rejects ambiguous lengths
/// instead of truncating.
fn extract_invoice_number_at(text: &str, label_end: usize) -> Option<String> {
    let (mut pos, _) = scan_intra_field_ws(text, label_end)?;
    let first_end = scan_ascii_digits(text, pos);
    if first_end == pos {
        return None;
    }
    if !has_clean_digit_right_boundary(text, first_end)
        || is_attached_date_or_amount_suffix(text, first_end)
    {
        return None;
    }

    let mut combined = String::with_capacity(24);
    combined.push_str(&text[pos..first_end]);
    pos = first_end;

    // Limit inter-group wrapping to at most one line break inside the number field
    // (covers 8+12 wrapped 20-digit numbers as well as 4-digit grouped numbers like
    // `0054 0931 0123 4567 8941`) while still inspecting any trailing clean digit
    // group so over-long grouped sequences are rejected rather than truncated.
    const MAX_GROUPS: usize = 6;
    let mut group_count = 1usize;
    let mut inter_group_newlines = 0usize;

    while let Some((next_pos, nl)) = scan_intra_field_ws(text, pos) {
        if next_pos == pos {
            break;
        }
        if inter_group_newlines + nl > 1 {
            break;
        }
        let next_end = scan_ascii_digits(text, next_pos);
        if next_end == next_pos {
            break;
        }
        // If the following digit token is clearly a separate date or amount (e.g.
        // `2026-05-06`, `2026年05月06日`, `100.00`, `100元`), the invoice number ended
        // before it.
        if is_attached_date_or_amount_suffix(text, next_end) {
            break;
        }
        // If the following digit token is immediately attached to an ASCII letter
        // (e.g. `012345678941A` or an adjacent unlabeled alphanumeric ID), refuse to
        // guess a boundary or silently truncate.
        if !has_clean_digit_right_boundary(text, next_end) {
            return None;
        }
        group_count += 1;
        if group_count > MAX_GROUPS {
            return None;
        }
        inter_group_newlines += nl;
        combined.push_str(&text[next_pos..next_end]);
        pos = next_end;
        if combined.len() > 20 {
            return None;
        }
    }

    if combined.len() == 8 || combined.len() == 20 {
        Some(combined)
    } else {
        None
    }
}

fn is_readable_title_candidate(cleaned: &str) -> bool {
    !cleaned.is_empty()
        && cleaned.chars().any(|c| {
            c.is_alphanumeric()
                || ('\u{4E00}'..='\u{9FFF}').contains(&c)
                || ('\u{3400}'..='\u{4DBF}').contains(&c)
        })
}

/// Extract the first readable, non-empty line from document text, stripping control
/// characters and BOM/zero-width markers and sanitizing for filename safety.
pub fn extract_first_meaningful_line(raw_text: &str) -> String {
    for raw_line in raw_text.split(['\n', '\r', '\u{2028}', '\u{2029}']) {
        let stripped: String = raw_line
            .trim_start_matches('\u{FEFF}')
            .chars()
            .filter(|&c| {
                !matches!(c, '\u{200B}'..='\u{200F}' | '\u{FEFF}')
                    && (!c.is_control() || c.is_whitespace())
            })
            .collect();
        let cleaned = sanitize_filename_component(&stripped, 80);
        if is_readable_title_candidate(&cleaned) {
            return cleaned;
        }
    }
    String::new()
}

/// Parse Chinese invoice metadata (`开票日期`, `发票号码` 8-digit or 20-digit, `发票代码` last 4 digits)
/// from extracted text while preserving leading zeros, intra-field digit grouping, strict
/// token boundaries, and real Gregorian calendar validation.
pub fn parse_invoice_info_from_text(raw_text: &str) -> String {
    let invoice_no = re_invoice_no_label()
        .find_iter(raw_text)
        .find_map(|m| extract_invoice_number_at(raw_text, m.end()))
        .unwrap_or_default();

    let invoice_code = re_invoice_code()
        .captures_iter(raw_text)
        .filter_map(|c| c.get(1))
        .find(|m| {
            let digits = m.as_str();
            (10..=12).contains(&digits.len()) && has_clean_digit_right_boundary(raw_text, m.end())
        })
        .map(|m| m.as_str().to_string())
        .unwrap_or_default();

    let date = re_invoice_date()
        .captures_iter(raw_text)
        .filter_map(|c| c.get(1))
        .find_map(|m| {
            if raw_text[m.end()..]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_digit())
            {
                return None;
            }
            let compact: String = m.as_str().chars().filter(|c| !is_horiz_ws(*c)).collect();
            let normalized = compact
                .replace(['年', '月'], "-")
                .replace('日', "")
                .replace(['/', '.'], "-");
            let parts: Vec<&str> = normalized.split('-').collect();
            if parts.len() == 3 {
                let year = parts[0].parse::<i32>().ok()?;
                let month = parts[1].parse::<u32>().ok()?;
                let day = parts[2].parse::<u32>().ok()?;
                if (1900..=2100).contains(&year) {
                    let valid_date = chrono::NaiveDate::from_ymd_opt(year, month, day)?;
                    return Some(valid_date.format("%Y-%m-%d").to_string());
                }
            }
            None
        })
        .unwrap_or_default();

    let mut out_parts: Vec<String> = Vec::with_capacity(3);
    if !date.is_empty() {
        out_parts.push(date);
    }
    if !invoice_no.is_empty() {
        out_parts.push(invoice_no);
    }
    if invoice_code.len() >= 4 {
        out_parts.push(invoice_code[invoice_code.len() - 4..].to_string());
    } else if !invoice_code.is_empty() {
        out_parts.push(invoice_code);
    }
    out_parts.join("_")
}

/// Decode a PDF text string (UTF-16BE BOM, UTF-16LE BOM, UTF-8 BOM, valid UTF-8, or PDFDocEncoding).
pub fn decode_pdf_string(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
            .collect();
        return String::from_utf16_lossy(&units)
            .trim_end_matches('\0')
            .to_string();
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        return String::from_utf16_lossy(&units)
            .trim_end_matches('\0')
            .to_string();
    }
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&bytes[3..])
            .trim_end_matches('\0')
            .to_string();
    }
    if let Ok(utf8) = std::str::from_utf8(bytes) {
        return utf8.trim_end_matches('\0').to_string();
    }

    // Fallback: ISO 32000-1 Annex D.2 PDFDocEncoding.
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        match b {
            0x00 => {}
            0x01..=0x7F => out.push(b as char),
            0x80 => out.push('\u{2022}'),
            0x81 => out.push('\u{2020}'),
            0x82 => out.push('\u{2021}'),
            0x83 => out.push('\u{2026}'),
            0x84 => out.push('\u{2014}'),
            0x85 => out.push('\u{2013}'),
            0x86 => out.push('\u{0192}'),
            0x87 => out.push('\u{2044}'),
            0x88 => out.push('\u{2039}'),
            0x89 => out.push('\u{203A}'),
            0x8A => out.push('\u{2212}'),
            0x8B => out.push('\u{2030}'),
            0x8C => out.push('\u{201E}'),
            0x8D => out.push('\u{201C}'),
            0x8E => out.push('\u{201D}'),
            0x8F => out.push('\u{2018}'),
            0x90 => out.push('\u{2019}'),
            0x91 => out.push('\u{201A}'),
            0x92 => out.push('\u{2122}'),
            0x93 => out.push('\u{FB01}'),
            0x94 => out.push('\u{FB02}'),
            0x95 => out.push('\u{0141}'),
            0x96 => out.push('\u{0152}'),
            0x97 => out.push('\u{0160}'),
            0x98 => out.push('\u{0178}'),
            0x99 => out.push('\u{017D}'),
            0x9A => out.push('\u{0131}'),
            0x9B => out.push('\u{0142}'),
            0x9C => out.push('\u{0153}'),
            0x9D => out.push('\u{0161}'),
            0x9E => out.push('\u{017E}'),
            0x9F | 0xAD => {}
            0xA0 => out.push('\u{20AC}'),
            0xA1..=0xFF => out.push(char::from(b)),
        }
    }
    out
}

fn decode_utf8_sig_ignore(bytes: &[u8]) -> String {
    let mut slice = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let mut out = String::with_capacity(slice.len());
    while !slice.is_empty() {
        match std::str::from_utf8(slice) {
            Ok(valid) => {
                out.push_str(valid);
                break;
            }
            Err(err) => {
                let valid_len = err.valid_up_to();
                if valid_len > 0 {
                    out.push_str(
                        std::str::from_utf8(&slice[..valid_len]).expect("valid utf-8 prefix"),
                    );
                }
                let skip = err.error_len().unwrap_or(slice.len() - valid_len);
                slice = &slice[valid_len + skip..];
            }
        }
    }
    out
}

fn resolve_pdf_object<'a>(
    doc: &'a lopdf::Document,
    mut obj: &'a lopdf::Object,
) -> Option<&'a lopdf::Object> {
    for _ in 0..8 {
        match obj {
            lopdf::Object::Reference(id) => {
                obj = doc.get_object(*id).ok()?;
            }
            other => return Some(other),
        }
    }
    None
}

fn load_readable_lopdf_doc(bytes: &[u8]) -> Option<lopdf::Document> {
    let mut doc = lopdf::Document::load_mem(bytes).ok()?;
    if doc.is_encrypted() && doc.decrypt("").is_err() {
        return None;
    }
    Some(doc)
}

fn extract_title_from_lopdf_doc(doc: &lopdf::Document) -> String {
    let Ok(info_ref) = doc.trailer.get(b"Info") else {
        return String::new();
    };
    let Some(lopdf::Object::Dictionary(info_dict)) = resolve_pdf_object(doc, info_ref) else {
        return String::new();
    };
    let Ok(title_obj) = info_dict.get(b"Title") else {
        return String::new();
    };
    let Some(lopdf::Object::String(raw_bytes, _)) = resolve_pdf_object(doc, title_obj) else {
        return String::new();
    };
    decode_pdf_string(raw_bytes).trim().to_string()
}

fn extract_first_page_text_from_lopdf_doc(doc: &lopdf::Document) -> String {
    let pages = doc.get_pages();
    let Some(&first_page) = pages.keys().next() else {
        return String::new();
    };
    doc.extract_text(&[first_page]).unwrap_or_default()
}

fn extract_first_page_text_lopdf(bytes: &[u8]) -> String {
    load_readable_lopdf_doc(bytes)
        .map(|doc| extract_first_page_text_from_lopdf_doc(&doc))
        .unwrap_or_default()
}

fn valid_title_or_empty(raw: &str) -> Option<String> {
    let cleaned = sanitize_filename_component(raw, 80);
    is_readable_title_candidate(&cleaned).then_some(cleaned)
}

fn extract_smart_recognized_text(
    mode: &str,
    filepath: Option<&str>,
    guard: &InputGuard,
    pdf_text_extractor: Option<&PdfTextExtractor>,
    pdf_title_extractor: Option<&PdfTitleExtractor>,
) -> String {
    let Some(path) = filepath else {
        return String::new();
    };
    if !Path::new(path).is_file() {
        return String::new();
    }
    let is_pdf = path.to_ascii_lowercase().ends_with(".pdf");

    if mode == "invoice_info" && is_pdf {
        let Ok(bytes) = guard.read_input_bytes(path, MAX_INPUT_PDF_FILE_SIZE) else {
            return String::new();
        };
        let text = pdf_text_extractor
            .and_then(|extractor| extractor(path, &bytes))
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| extract_first_page_text_lopdf(&bytes));
        return parse_invoice_info_from_text(&text);
    }

    if mode == "content_title" {
        if is_pdf {
            let Ok(bytes) = guard.read_input_bytes(path, MAX_INPUT_PDF_FILE_SIZE) else {
                return String::new();
            };
            // 1. Prefer valid PDF metadata Title (PDFium first, then single lopdf parse).
            if let Some(title) = pdf_title_extractor
                .and_then(|extractor| extractor(path, &bytes))
                .and_then(|t| valid_title_or_empty(&t))
            {
                return title;
            }
            let lopdf_doc = load_readable_lopdf_doc(&bytes);
            if let Some(ref doc) = lopdf_doc {
                if let Some(title) = valid_title_or_empty(&extract_title_from_lopdf_doc(doc)) {
                    return title;
                }
            }
            // 2. Fallback to first meaningful line of first-page body text (no OCR in preview).
            if let Some(text) = pdf_text_extractor
                .and_then(|extractor| extractor(path, &bytes))
                .filter(|t| !t.trim().is_empty())
            {
                let line = extract_first_meaningful_line(&text);
                if !line.is_empty() {
                    return line;
                }
            }
            if let Some(ref doc) = lopdf_doc {
                let text = extract_first_page_text_from_lopdf_doc(doc);
                let line = extract_first_meaningful_line(&text);
                if !line.is_empty() {
                    return line;
                }
            }
            return String::new();
        } else {
            let Ok(mut file) = guard.open_input(path, false) else {
                return String::new();
            };
            let mut buf = Vec::with_capacity(4096);
            if (&mut file).take(4096).read_to_end(&mut buf).is_err() {
                return String::new();
            }
            let text = decode_utf8_sig_ignore(&buf);
            return extract_first_meaningful_line(&text);
        }
    }

    String::new()
}
