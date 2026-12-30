//! FileKit document engine. File reads always go through a handle grant.
pub mod assemble;
pub(crate) mod extract;
pub(crate) mod optimize;
pub mod output;
pub mod overlay;
pub mod source;
pub mod split;
pub mod workbench;
pub use output::Job;
pub mod images;
use filekit_core::{CancelCheck, DesktopError};
pub type Result<T> = std::result::Result<T, DesktopError>;
pub fn error(e: impl std::fmt::Display) -> DesktopError {
    DesktopError::new("PDF_ERROR", e.to_string())
}
pub const MAX_PAGES: usize = 100_000;
pub const MAX_FILES: usize = 3000;
pub const MAX_SOURCE_PAGES: usize = 10_000;
pub const MAX_PIXELS: u64 = 32_000_000;
pub use filekit_security::input_guard::InputGuard;
pub use source::Source;
pub fn number(v: &serde_json::Value, min: usize, max: usize, label: &str) -> Result<usize> {
    v.as_f64()
        .filter(|n| n.fract() == 0.0 && *n >= min as f64 && *n <= max as f64)
        .map(|n| n as usize)
        .ok_or_else(|| error(format!("{label}须为 {min}–{max} 的整数")))
}
pub fn integer(
    o: &serde_json::Value,
    key: &str,
    def: usize,
    min: usize,
    max: usize,
) -> Result<usize> {
    o.get(key)
        .filter(|v| !v.is_null())
        .map_or(Ok(def), |v| number(v, min, max, key))
}
pub fn strings(v: &serde_json::Value) -> Result<Vec<String>> {
    paths_with_limit(v, MAX_FILES)
}
fn paths_with_limit(v: &serde_json::Value, limit: usize) -> Result<Vec<String>> {
    let a = v
        .as_array()
        .filter(|a| !a.is_empty() && a.len() <= limit)
        .ok_or_else(|| error(format!("请选择 1–{limit} 个文件")))?;
    a.iter()
        .map(|s| {
            s.as_str()
                .filter(|p| !p.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| error("文件路径无效"))
        })
        .collect()
}
