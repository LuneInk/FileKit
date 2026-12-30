//! Lossless PDF structure optimization: stream compression, bottom-up identical
//! object & stream deduplication, stronger Flate recompression, and unreferenced
//! object pruning.
use super::*;
use flate2::{write::ZlibEncoder, Compression};
use lopdf::{Dictionary, Document, Object, ObjectId};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::Write;

const MAX_RECOMPRESS_RAW_BYTES: usize = 32 * 1024 * 1024;

fn hash_object(obj: &Object, hasher: &mut Sha256) {
    match obj {
        Object::Null => hasher.update([0]),
        Object::Boolean(b) => hasher.update([1, u8::from(*b)]),
        Object::Integer(i) => {
            hasher.update([2]);
            hasher.update(i.to_le_bytes());
        }
        Object::Real(f) => {
            hasher.update([3]);
            hasher.update(f.to_bits().to_le_bytes());
        }
        Object::Name(n) => {
            hasher.update([4]);
            hasher.update((n.len() as u64).to_le_bytes());
            hasher.update(n);
        }
        Object::String(s, fmt) => {
            hasher.update([5, *fmt as u8]);
            hasher.update((s.len() as u64).to_le_bytes());
            hasher.update(s);
        }
        Object::Array(a) => {
            hasher.update([6]);
            hasher.update((a.len() as u64).to_le_bytes());
            for item in a {
                hash_object(item, hasher);
            }
        }
        Object::Dictionary(d) => {
            hasher.update([7]);
            hash_dict(d, hasher, false);
        }
        Object::Reference(id) => {
            hasher.update([8]);
            hasher.update(id.0.to_le_bytes());
            hasher.update(id.1.to_le_bytes());
        }
        Object::Stream(_) => {
            hasher.update([9]);
        }
    }
}

fn hash_dict(dict: &Dictionary, hasher: &mut Sha256, skip_length: bool) {
    let mut keys: Vec<&[u8]> = dict.iter().map(|(k, _)| k.as_slice()).collect();
    keys.sort_unstable();
    for key in keys {
        if skip_length && key == b"Length" {
            continue;
        }
        if let Ok(val) = dict.get(key) {
            hasher.update((key.len() as u64).to_le_bytes());
            hasher.update(key);
            hash_object(val, hasher);
        }
    }
}

fn is_dedup_eligible_stream(dict: &Dictionary) -> bool {
    if let Ok(ty) = dict.get(b"Type").and_then(Object::as_name) {
        if matches!(ty, b"XRef" | b"ObjStm") {
            return false;
        }
    }
    !dict.has(b"Parent") && !dict.has(b"P")
}

fn is_dedup_eligible_dict(dict: &Dictionary) -> bool {
    if let Ok(ty) = dict.get(b"Type").and_then(Object::as_name) {
        if matches!(
            ty,
            b"Page"
                | b"Pages"
                | b"Catalog"
                | b"Annot"
                | b"Outlines"
                | b"StructElem"
                | b"StructTreeRoot"
        ) {
            return false;
        }
    }
    if let Ok(sub) = dict.get(b"Subtype").and_then(Object::as_name) {
        if matches!(
            sub,
            b"Link" | b"Widget" | b"Popup" | b"Text" | b"Highlight" | b"Ink"
        ) {
            return false;
        }
    }
    for forbidden in [
        &b"Parent"[..],
        b"P",
        b"Kids",
        b"Next",
        b"Prev",
        b"First",
        b"Last",
        b"Fields",
        b"Annots",
        b"AcroForm",
        b"Outlines",
    ] {
        if dict.has(forbidden) {
            return false;
        }
    }
    true
}

fn collect_protected_ids(doc: &Document) -> HashSet<ObjectId> {
    let mut protected = HashSet::new();
    for key in [&b"Root"[..], b"Info", b"Encrypt"] {
        if let Ok(id) = doc.trailer.get(key).and_then(Object::as_reference) {
            protected.insert(id);
        }
    }
    for page_id in doc.get_pages().into_values() {
        protected.insert(page_id);
        if let Ok(page) = doc.get_dictionary(page_id) {
            if let Ok(id) = page.get(b"Parent").and_then(Object::as_reference) {
                protected.insert(id);
            }
            if let Ok(annots_ref) = page.get(b"Annots") {
                if let Ok(id) = annots_ref.as_reference() {
                    protected.insert(id);
                }
                if let Ok((_, Object::Array(arr))) = doc.dereference(annots_ref) {
                    for item in arr {
                        if let Ok(id) = item.as_reference() {
                            protected.insert(id);
                        }
                    }
                }
            }
        }
    }
    protected
}

/// Optimize `doc` in-place prior to serialization.
///
/// Always deflates uncompressed streams (matching 2.7.1 `deflate=True`).
/// When `lossless` is enabled, also deduplicates identical streams and
/// resource objects bottom-up across pages/sources, recompresses simple Flate
/// streams at level 9 if strictly smaller, prunes unreachable objects, and
/// renumbers the object table.
pub(crate) fn optimize(doc: &mut Document, lossless: bool, ctl: &dyn CancelCheck) -> Result<()> {
    ctl.check()?;
    // Always deflate newly built or uncompressed streams.
    doc.compress();
    if !lossless {
        doc.prune_objects();
        return Ok(());
    }

    // 1. Recompress simple FlateDecode streams at best compression if strictly smaller.
    let ids: Vec<ObjectId> = doc.objects.keys().copied().collect();
    for id in ids {
        ctl.check()?;
        let Some(Object::Stream(stream)) = doc.objects.get_mut(&id) else {
            continue;
        };
        if !stream.allows_compression || stream.content.len() < 64 {
            continue;
        }
        let is_plain_flate = stream.dict.get(b"Filter").and_then(Object::as_name).ok()
            == Some(b"FlateDecode")
            && !stream.dict.has(b"DecodeParms");
        if !is_plain_flate {
            continue;
        }
        if let Ok(raw) = stream.decompressed_content_with_limit(MAX_RECOMPRESS_RAW_BYTES) {
            let mut enc = ZlibEncoder::new(Vec::new(), Compression::best());
            if enc.write_all(&raw).is_ok() {
                if let Ok(better) = enc.finish() {
                    if better.len() + 8 < stream.content.len() {
                        stream.set_content(better);
                    }
                }
            }
        }
    }

    // 2. Bottom-up deduplication of identical indirect streams and shared
    // resource objects (ColorSpace arrays, ICC profiles, Fonts, Images, Forms).
    let protected = collect_protected_ids(doc);
    for _ in 0..4 {
        ctl.check()?;
        let mut seen: HashMap<[u8; 32], ObjectId> = HashMap::new();
        let mut remap: HashMap<ObjectId, ObjectId> = HashMap::new();
        let mut ordered_ids: Vec<ObjectId> = doc.objects.keys().copied().collect();
        ordered_ids.sort_unstable();
        for id in ordered_ids {
            if protected.contains(&id) {
                continue;
            }
            let Some(obj) = doc.objects.get(&id) else {
                continue;
            };
            let mut hasher = Sha256::new();
            match obj {
                Object::Stream(stream) if is_dedup_eligible_stream(&stream.dict) => {
                    hasher.update(b"STREAM");
                    hash_dict(&stream.dict, &mut hasher, true);
                    hasher.update((stream.content.len() as u64).to_le_bytes());
                    hasher.update(&stream.content);
                }
                Object::Dictionary(dict) if is_dedup_eligible_dict(dict) => {
                    hasher.update(b"DICT");
                    hash_dict(dict, &mut hasher, false);
                }
                Object::Array(arr) => {
                    // Skip arrays referencing protected structural nodes (pages/annots).
                    if arr.iter().any(|item| {
                        item.as_reference()
                            .ok()
                            .is_some_and(|r| protected.contains(&r))
                    }) {
                        continue;
                    }
                    hasher.update(b"ARR");
                    hash_object(obj, &mut hasher);
                }
                _ => continue,
            }
            let digest: [u8; 32] = hasher.finalize().into();
            if let Some(&canonical) = seen.get(&digest) {
                remap.insert(id, canonical);
            } else {
                seen.insert(digest, id);
            }
        }
        if remap.is_empty() {
            break;
        }
        doc.traverse_objects(|obj| {
            if let Object::Reference(ref mut target) = obj {
                if let Some(&canonical) = remap.get(target) {
                    *target = canonical;
                }
            }
        });
        for dup in remap.keys() {
            doc.objects.remove(dup);
        }
    }

    // 3. Remove unreachable objects and compact object numbering.
    doc.prune_objects();
    doc.renumber_objects();
    Ok(())
}
