//! Checkpoint-specific invariants. Unlike an editable workspace, a scan
//! checkpoint may only record evidence for markers the detector actually found.
use filekit_core::scan_types::MarkerEvidence;
use filekit_pdf::{error, Result};
use serde::Deserialize;
use serde_json::Value;

pub(super) fn restore(
    saved: &Value,
    markers: &[usize],
    total: usize,
) -> Result<Vec<MarkerEvidence>> {
    if saved.is_null() {
        return Ok(Vec::new()); // Earlier checkpoints did not include evidence.
    }
    let invalid = || error("扫描识别记录无效，请重新扫描");
    let rows = saved
        .as_array()
        .filter(|rows| rows.len() <= markers.len())
        .ok_or_else(invalid)?;
    let mut items = Vec::with_capacity(rows.len());
    let mut previous = None;
    for row in rows {
        let item = MarkerEvidence::deserialize(row).map_err(|_| invalid())?;
        if previous.is_some_and(|index| index >= item.page_index)
            || markers.binary_search(&item.page_index).is_err()
            || !item.is_valid(total)
        {
            return Err(invalid());
        }
        previous = Some(item.page_index);
        items.push(item);
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn checkpoint_must_describe_real_markers_without_duplicate_or_invalid_boxes() {
        let markers = [0, 2];
        assert!(restore(&Value::Null, &markers, 4).unwrap().is_empty());
        let hit = json!({"kind":"stamp", "bbox":[0.1,0.2,0.3,0.4]});
        let row = json!({"page_index":2,"hits":[hit]});
        assert!(restore(&json!([row]), &markers, 4).is_ok());
        for invalid in [
            json!([row, row]),
            json!([{"page_index":1,"hits":[hit]}]),
            json!([{"page_index":2,"hits":[hit,hit]}]),
            json!([{"page_index":2,"hits":[{"kind":"qrcode","bbox":[0.5,0.1,0.6,0.1]}]}]),
        ] {
            assert!(restore(&invalid, &markers, 4).is_err());
        }
    }
}
