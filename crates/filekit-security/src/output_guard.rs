//! Match the resolved destination with a directory granted by the host.
//! A blank destination in a split/rename command means the input's own directory.
use super::{
    canonical_output_path, contains_path, grant_key, verify_identity, DesktopError, PathKind,
    SavedIdentity,
};
use serde_json::Value;
use std::{collections::HashSet, path::Path};

#[derive(Clone)]
pub struct OutputGuard {
    roots: Vec<(String, SavedIdentity)>,
    implicit: HashSet<String>,
}

fn denied() -> DesktopError {
    DesktopError::new(
        "PATH_NOT_AUTHORIZED",
        "输出目录未授权或已发生变化，请重新选择",
    )
}

impl OutputGuard {
    pub fn from_params(method: &str, p: &Value) -> Result<Self, DesktopError> {
        let mut roots = vec![];
        if let Some(m) = p["_output_identities"].as_object() {
            for (root, v) in m {
                let saved: SavedIdentity =
                    serde_json::from_value(v.clone()).map_err(|_| denied())?;
                if !super::same_path(root, &saved.canonical) {
                    return Err(denied());
                }
                roots.push((root.to_owned(), saved));
            }
        }
        let mut implicit = HashSet::new();
        let destination = match method {
            "pdf_split.execute_async" => &p["config"]["output_dir"],
            "rename.execute" | "scan_split.execute_async" => &p["output_dir"],
            _ => return Ok(Self { roots, implicit }),
        };
        if destination.as_str().unwrap_or_default().is_empty() {
            for id in p["_input_identities"]
                .as_object()
                .into_iter()
                .flat_map(|o| o.values())
            {
                if let Some(parent) = id["canonical"].as_str().and_then(|s| Path::new(s).parent()) {
                    implicit.insert(grant_key(&parent.to_string_lossy()));
                }
            }
        }
        Ok(Self { roots, implicit })
    }
    pub fn check(&self, path: &Path) -> Result<(), DesktopError> {
        self.resolve_authorized(path).map(drop)
    }

    /// Return exactly the resolved directory that passed the grant check. A caller
    /// must not re-resolve a potentially different alias when saving a receipt.
    pub fn resolve_authorized(&self, path: &Path) -> Result<String, DesktopError> {
        if !path.is_absolute() {
            return Err(denied());
        }
        let current = canonical_output_path(path.to_str().ok_or_else(denied)?)?;
        for (root, identity) in &self.roots {
            if contains_path(root, &current) {
                verify_identity(root, identity, PathKind::Directory)?;
                return Ok(current);
            }
        }
        if self.implicit.contains(&grant_key(&current)) {
            return Ok(current);
        }
        Err(denied())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn refuses_replaced_destination_before_publication() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("dest");
        std::fs::create_dir(&dir).unwrap();
        let saved = crate::capture_identity(dir.to_str().unwrap(), PathKind::Directory).unwrap();
        let guard = OutputGuard::from_params(
            "pdf_tools.run",
            &json!({"_output_identities":{(saved.canonical.clone()):saved}}),
        )
        .unwrap();
        guard.check(&dir.join("child")).unwrap();
        assert!(guard.check(temp.path()).is_err());
        std::fs::rename(&dir, temp.path().join("old")).unwrap();
        std::fs::create_dir(&dir).unwrap();
        assert!(guard.check(&dir).is_err());
    }
}
