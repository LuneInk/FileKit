//! A restored review may merge adjacent segments. It must never silently drop,
//! reorder, duplicate or reinsert pages that the user chose to exclude.
use super::{check_integer, validate_settings, DesktopError, WorkspaceSource, OPTION_KEYS};
use filekit_core::scan_types::{read_suspects, review_pages, MarkerEvidence, SuspectPage};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashSet;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkspaceReview {
    pub source: usize,
    pub total: usize,
    pub markers: Vec<usize>,
    pub segments: Vec<Vec<usize>>,
    pub options: Map<String, Value>,
    pub expanded: bool,
    #[serde(
        default,
        rename = "markerEvidence",
        skip_serializing_if = "Vec::is_empty"
    )]
    marker_evidence: Vec<MarkerEvidence>,
    #[serde(
        default,
        rename = "suspectPages",
        skip_serializing_if = "Vec::is_empty"
    )]
    suspect_pages: Vec<SuspectPage>,
}

fn invalid() -> DesktopError {
    DesktopError::new("INVALID_WORKSPACE", "工作区复核分段与原文档不一致")
}

// Save only detector names and page-relative geometry, never QR contents
// or OCR text. Missing metadata from older sessions is harmless.
fn evidence(raw: Option<&Value>, total: usize) -> Result<Vec<MarkerEvidence>, DesktopError> {
    let Some(data) = raw.filter(|v| !v.is_null()) else {
        return Ok(Vec::new());
    };
    let items = data
        .as_array()
        .filter(|a| a.len() <= total)
        .ok_or_else(invalid)?;
    let mut pages = HashSet::new();
    let mut result = Vec::with_capacity(items.len());
    for value in items {
        let item = MarkerEvidence::deserialize(value).map_err(|_| invalid())?;
        if !item.is_valid(total) || !pages.insert(item.page_index) {
            return Err(invalid());
        }
        result.push(item);
    }
    Ok(result)
}

pub(super) fn validate(
    raw: &Value,
    sources: &[WorkspaceSource],
) -> Result<WorkspaceReview, DesktopError> {
    let source = check_integer(&raw["source"], sources.len().saturating_sub(1) as u64, 0)? as usize;
    let doc = sources.get(source).ok_or_else(invalid)?;
    let total = check_integer(&raw["total"], 100_000, 1)? as usize;
    if total as u64 != doc.page_count
        || doc.kind != "pdf"
        || doc.role.as_deref() == Some("reference")
    {
        return Err(invalid());
    }
    let options = validate_settings(&raw["options"], OPTION_KEYS)?;
    let exclude = options
        .get("exclude_marker_page")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let items = raw["markers"]
        .as_array()
        .filter(|m| m.len() <= total)
        .ok_or_else(invalid)?;
    let mut markers = Vec::with_capacity(items.len());
    for v in items {
        markers.push(check_integer(v, (total - 1) as u64, 0)? as usize);
    }
    markers.sort_unstable();
    markers.dedup();

    let segments = {
        let mut expected =
            review_pages(total, if exclude { &markers } else { &[] }).ok_or_else(invalid)?;
        let groups = raw["segments"]
            .as_array()
            .filter(|a| a.len() <= total)
            .ok_or_else(invalid)?;
        let mut segments = Vec::with_capacity(groups.len());
        for group in groups {
            let pages = group
                .as_array()
                .filter(|a| !a.is_empty() && a.len() <= total)
                .ok_or_else(invalid)?;
            let mut parsed = Vec::with_capacity(pages.len());
            for value in pages {
                let page = check_integer(value, (total - 1) as u64, 0)? as usize;
                if expected.next() != Some(page) {
                    return Err(invalid());
                }
                parsed.push(page);
            }
            segments.push(parsed);
        }
        if expected.next().is_some() {
            return Err(invalid());
        }
        segments
    };
    Ok(WorkspaceReview {
        source,
        total,
        markers,
        segments,
        options,
        expanded: raw["expanded"].as_bool() != Some(false),
        marker_evidence: evidence(raw.get("markerEvidence"), total)?,
        suspect_pages: read_suspects(&raw["suspectPages"], 0..total).ok_or_else(invalid)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn doc() -> WorkspaceSource {
        serde_json::from_value(json!({"path":"C:/book.pdf","name":"book.pdf","kind":"pdf","page_count":5,"size":100,"signature":"abc"})).unwrap()
    }
    fn review() -> Value {
        json!({"source":0,"total":5,"markers":[0,2],"segments":[[1,3,4]],
            "options":{"exclude_marker_page":true,"auto_match":"all","roi_strict":true,"min_segment_pages":2,"max_segment_pages":10},
            "markerEvidence":[{"page_index":0,"hits":[{"kind":"qrcode","bbox":[0.1,0.2,0.2,0.4],"text":"do not store"}]}]})
    }
    #[test]
    fn review_hints_allow_markers_and_non_markers_without_payloads() {
        let mut data = review();
        let hint = json!({"page_index":1,"reason":"qr_undecoded"});
        data["suspectPages"] = json!([hint, {"page_index":2,"reason":"stamp_borderline"}]);
        let encoded = serde_json::to_value(validate(&data, &[doc()]).unwrap()).unwrap();
        assert_eq!(encoded["suspectPages"], data["suspectPages"]);
        for invalid in [
            json!([hint, hint]),
            json!([{"page_index":1, "reason":"qr_undecoded","text":"private"}]),
            json!([{"page_index":5, "reason":"feature_borderline"}]),
            json!([{"page_index":1, "reason":"unknown"}]),
        ] {
            data["suspectPages"] = invalid;
            assert!(validate(&data, &[doc()]).is_err());
        }
    }

    #[test]
    fn evidence_survives_roundtrip_without_decoded_text() {
        let mut data = review();
        let encoded = serde_json::to_value(validate(&data, &[doc()]).unwrap()).unwrap();
        assert!(!encoded.to_string().contains("do not store"));
        assert_eq!(encoded["options"], data["options"]);
        assert_eq!(
            encoded["markerEvidence"][0]["hits"][0]["bbox"],
            json!([0.1, 0.2, 0.2, 0.4])
        );
        data.as_object_mut().unwrap().remove("markerEvidence");
        assert!(validate(&data, &[doc()]).is_ok());
    }
    #[test]
    fn removed_marker_keeps_geometry_for_undo_but_must_still_exist_in_source() {
        let mut data = review();
        data["markers"] = json!([2]);
        data["segments"] = json!([[0, 1, 3, 4]]);
        let stored = validate(&data, &[doc()]).unwrap();
        assert_eq!(stored.marker_evidence[0].page_index, 0);
        data["markerEvidence"][0]["page_index"] = json!(5);
        assert!(validate(&data, &[doc()]).is_err());
    }
    #[test]
    fn rejects_changed_page_coverage_order_and_invalid_evidence() {
        for segments in [
            json!([[1, 3]]),
            json!([[3, 1, 4]]),
            json!([[1, 2, 3, 4]]),
            json!([[1, 1, 4]]),
        ] {
            let mut data = review();
            data["segments"] = segments;
            assert!(validate(&data, &[doc()]).is_err());
        }
        let mut data = review();
        data["markerEvidence"][0]["hits"][0]["bbox"] = json!([0.9, 0.1, 0.4, 0.5]);
        assert!(validate(&data, &[doc()]).is_err());
    }
}
