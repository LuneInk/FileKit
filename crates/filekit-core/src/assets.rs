//! Only load native code from the installed app or this workspace in debug builds.
//! In particular a PDF's directory and the current directory are not search roots.
use crate::DesktopError;
use sha2::{Digest, Sha256};
use std::path::PathBuf;

fn roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            roots.push(dir.join("assets"));
            roots.push(dir.join("resources/assets"));
        }
    }
    #[cfg(any(debug_assertions, test))]
    roots.push(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets"));
    roots
}

pub fn asset(relative: &str) -> Result<PathBuf, DesktopError> {
    let expected = include_str!("../../../assets/runtime.sha256")
        .lines()
        .filter_map(|row| row.split_once("  "))
        .find_map(|(hash, name)| (name == relative).then_some(hash))
        .ok_or_else(|| DesktopError::new("ASSET_UNKNOWN", "未知资源"))?;
    for root in roots() {
        let path = root.join(relative);
        if !path.is_file() {
            continue;
        }
        let mut hash = Sha256::new();
        std::io::copy(&mut std::fs::File::open(&path)?, &mut hash)?;
        if format!("{:x}", hash.finalize()) != expected {
            return Err(DesktopError::new(
                "ASSET_HASH",
                format!("组件 {relative} 校验失败，请完整解压或重新安装 FileKit 后重启。"),
            ));
        }
        return Ok(std::fs::canonicalize(path)?);
    }
    Err(DesktopError::new(
        "ASSET_MISSING",
        format!("缺少组件 {relative}，请完整解压或重新安装 FileKit 后重启。"),
    ))
}
