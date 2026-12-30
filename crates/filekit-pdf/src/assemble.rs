use super::*;
use lopdf::{dictionary, Bookmark, Dictionary, Document, Object, ObjectId};
use std::collections::{HashMap, HashSet};

/// The output page number is independent of the order in which sources are loaded.
#[derive(Clone, Copy, Debug)]
pub struct Selection {
    pub position: usize,
    pub index: usize,
    pub rotation: i64,
}

pub struct Assembler {
    pub doc: Document,
    pub pages: Vec<ObjectId>,
    root: ObjectId,
    fields: Vec<Object>,
    form_defaults: Dictionary,
    sources: usize,
}

/// One immutable page tree per input. Output object IDs and copied objects
/// still belong to the individual Assembler, never to a previous segment.
pub struct IndexedDocument<'a> {
    doc: &'a Document,
    pages: Vec<ObjectId>,
    ids: HashSet<ObjectId>,
    outlines: Vec<(usize, String, usize)>,
}

impl<'a> IndexedDocument<'a> {
    pub fn new(doc: &'a Document) -> Self {
        let pages: Vec<_> = doc.get_pages().into_values().collect();
        Self {
            ids: pages.iter().copied().collect(),
            outlines: read_bookmarks(doc, &pages),
            doc,
            pages,
        }
    }
}

struct Import<'a> {
    doc: &'a Document,
    out: &'a mut Document,
    pages: &'a HashSet<ObjectId>,
    mapped: HashMap<ObjectId, ObjectId>,
    pending: Vec<(ObjectId, ObjectId)>,
}

fn inherit(doc: &Document, d: &mut Dictionary, keys: &[&[u8]]) {
    let mut parent = d.get(b"Parent").and_then(Object::as_reference).ok();
    for _ in 0..64 {
        let Some(p) = parent.and_then(|id| doc.get_dictionary(id).ok()) else {
            break;
        };
        for &k in keys {
            if !d.has(k) {
                if let Ok(v) = p.get(k) {
                    d.set(k, v.clone());
                }
            }
        }
        parent = p.get(b"Parent").and_then(Object::as_reference).ok();
    }
    d.remove(b"Parent");
}

// Only copy the object graph reachable from the selected pages. A reference
// is registered before traversing its children, including cyclic annotations.
impl Import<'_> {
    fn rewrite(&mut self, o: &mut Object, depth: usize) -> Result<()> {
        if depth > 100 {
            return Err(error("PDF 对象嵌套过深"));
        }
        match o {
            Object::Reference(id) => {
                if let Some(mapped) = self.mapped.get(id) {
                    *id = *mapped;
                } else if self.pages.contains(id) || !self.doc.objects.contains_key(id) {
                    *o = Object::Null;
                } else {
                    let new = self.out.new_object_id();
                    self.pending.push((*id, new));
                    self.mapped.insert(*id, new);
                    *id = new;
                }
            }
            Object::Array(a) => {
                for v in a {
                    self.rewrite(v, depth + 1)?;
                }
            }
            Object::Dictionary(d) => self.dict(d, depth + 1)?,
            Object::Stream(s) => self.dict(&mut s.dict, depth + 1)?,
            _ => {}
        }
        Ok(())
    }

    fn dict(&mut self, d: &mut Dictionary, depth: usize) -> Result<()> {
        for (_, v) in d.iter_mut() {
            self.rewrite(v, depth)?;
        }
        Ok(())
    }

    fn flush(&mut self, ctl: &dyn CancelCheck) -> Result<()> {
        while let Some((old, new)) = self.pending.pop() {
            ctl.check()?;
            let mut obj = self.doc.objects[&old].clone();
            self.rewrite(&mut obj, 0)?;
            self.out.objects.insert(new, obj);
        }
        Ok(())
    }

    fn annotation_keep(&self, a: &Object) -> Result<Option<(Option<ObjectId>, Dictionary)>> {
        let (orig_id, resolved) = self.doc.dereference(a).map_err(error)?;
        let mut d = resolved.as_dict().map_err(error)?.clone();
        // Drop links to removed pages. Named destinations are resolved before
        // importing, since their original catalog does not accompany the page.
        if d.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Link") {
            let action = d
                .get_deref(b"A", self.doc)
                .and_then(Object::as_dict)
                .ok()
                .cloned();
            let goto = action
                .as_ref()
                .is_some_and(|a| a.get(b"S").and_then(Object::as_name).ok() == Some(b"GoTo"));
            let dest = if goto {
                action.as_ref().and_then(|a| a.get(b"D").ok())
            } else {
                d.get(b"Dest").ok()
            };
            if let Some(dest) = dest {
                let Some(arr) = resolve_destination(self.doc, dest) else {
                    return Ok(None);
                };
                if !arr
                    .first()
                    .and_then(|o| o.as_reference().ok())
                    .is_some_and(|id| self.mapped.contains_key(&id))
                {
                    return Ok(None);
                }
                if let Some(ref mut act) = action.filter(|_| goto) {
                    act.set("D", arr);
                    d.set("A", act.clone());
                } else {
                    d.set("Dest", arr);
                }
            }
        }
        let widget = d.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Widget");
        if widget {
            inherit(
                self.doc,
                &mut d,
                &[
                    b"FT", b"V", b"DV", b"Ff", b"T", b"DA", b"Q", b"Opt", b"MaxLen",
                ],
            );
            d.remove(b"Kids");
        }
        d.remove(b"P");
        Ok(Some((orig_id, d)))
    }

    fn import_page_annotations(
        &mut self,
        annots: &[Object],
        page: ObjectId,
        fields: &mut Vec<Object>,
    ) -> Result<Vec<Object>> {
        // Two-pass import per page: pre-allocate IDs for every kept annotation
        // on this page so `/Popup` <-> `/Parent` links point to this page's own
        // copy even when the same source page is duplicated multiple times.
        let mut prepared = Vec::with_capacity(annots.len());
        let mut saved_mappings: Vec<(ObjectId, Option<ObjectId>)> = Vec::new();
        for annot in annots {
            if let Some((orig_id, dict)) = self.annotation_keep(annot)? {
                let new_id = self.out.new_object_id();
                if let Some(old_id) = orig_id {
                    let prev = self.mapped.insert(old_id, new_id);
                    saved_mappings.push((old_id, prev));
                }
                prepared.push((new_id, dict));
            }
        }
        let mut objects = Vec::with_capacity(prepared.len());
        for (new_id, mut d) in prepared {
            let widget = d.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Widget");
            self.dict(&mut d, 0)?;
            d.set("P", page);
            self.out.objects.insert(new_id, Object::Dictionary(d));
            let obj = Object::Reference(new_id);
            if widget {
                fields.push(obj.clone());
            }
            objects.push(obj);
        }
        // Restore prior mappings so any subsequent duplicate of this page gets
        // fresh independent annotation IDs.
        for (old_id, prev) in saved_mappings.into_iter().rev() {
            if let Some(prev_id) = prev {
                self.mapped.insert(old_id, prev_id);
            } else {
                self.mapped.remove(&old_id);
            }
        }
        Ok(objects)
    }
}

fn resolve_destination(doc: &Document, v: &Object) -> Option<Vec<Object>> {
    let v = doc.dereference(v).ok()?.1;
    if let Ok(arr) = v.as_array() {
        return Some(arr.clone());
    }
    let name = v.as_name().or_else(|_| v.as_str()).ok()?;
    let catalog = doc.catalog().ok()?;
    let get_array = |val: &Object| -> Option<Vec<Object>> {
        let o = doc.dereference(val).ok()?.1;
        let a = o
            .as_array()
            .or_else(|_| o.as_dict()?.get_deref(b"D", doc)?.as_array())
            .ok()?;
        Some(a.clone())
    };
    if let Ok(val) = catalog
        .get_deref(b"Dests", doc)
        .and_then(Object::as_dict)
        .and_then(|d| d.get(name))
    {
        return get_array(val);
    }
    let root = catalog
        .get_deref(b"Names", doc)
        .ok()?
        .as_dict()
        .ok()?
        .get(b"Dests")
        .ok()?;
    let mut stack = vec![root];
    let mut seen = HashSet::new();
    while let Some(node) = stack.pop() {
        let (id, node) = doc.dereference(node).ok()?;
        if id.is_some_and(|id| !seen.insert(id)) {
            continue;
        }
        let d = node.as_dict().ok()?;
        if let Ok(names) = d.get_deref(b"Names", doc).and_then(Object::as_array) {
            for pair in names.as_chunks::<2>().0 {
                if pair[0].as_str().ok() == Some(name) {
                    return get_array(&pair[1]);
                }
            }
        }
        if let Ok(kids) = d.get_deref(b"Kids", doc).and_then(Object::as_array) {
            stack.extend(kids);
        }
    }
    None
}

pub fn bookmarks(doc: &Document) -> Vec<(usize, String, usize)> {
    read_bookmarks(doc, &doc.get_pages().into_values().collect::<Vec<_>>())
}

fn read_bookmarks(doc: &Document, index: &[ObjectId]) -> Vec<(usize, String, usize)> {
    let mut marks = Vec::new();
    let pages: HashMap<_, _> = index
        .iter()
        .copied()
        .enumerate()
        .map(|(n, id)| (id, n + 1))
        .collect();
    let mut stack = vec![];
    let mut seen = HashSet::new();
    if let Ok(root) = doc
        .catalog()
        .and_then(|d| d.get_deref(b"Outlines", doc))
        .and_then(Object::as_dict)
    {
        if let Ok(id) = root.get(b"First").and_then(Object::as_reference) {
            stack.push((1usize, id));
        }
    }
    while let Some((level, id)) = stack.pop() {
        if level > 64 || !seen.insert(id) {
            continue;
        }
        let Ok(d) = doc.get_dictionary(id) else {
            continue;
        };
        if let Ok(next) = d.get(b"Next").and_then(Object::as_reference) {
            stack.push((level, next));
        }
        if let Ok(first) = d.get(b"First").and_then(Object::as_reference) {
            stack.push((level + 1, first));
        }
        let dest = d
            .get(b"Dest")
            .or_else(|_| d.get_deref(b"A", doc)?.as_dict()?.get(b"D"));
        let Some(arr) = dest.ok().and_then(|v| resolve_destination(doc, v)) else {
            continue;
        };
        let Some(page) = arr
            .first()
            .and_then(|o| o.as_reference().ok())
            .and_then(|id| pages.get(&id))
        else {
            continue;
        };
        if let Ok(title) = d
            .get_deref(b"Title", doc)
            .and_then(lopdf::decode_text_string)
        {
            marks.push((level, title, *page));
        }
    }
    marks
}

impl Assembler {
    pub fn new(count: usize) -> Result<Self> {
        if !(1..=MAX_PAGES).contains(&count) {
            return Err(error("无效的输出页数"));
        }
        let mut doc = Document::with_version("1.7");
        let root = doc.new_object_id();
        let pages = (0..count).map(|_| doc.new_object_id()).collect();
        Ok(Self {
            doc,
            root,
            pages,
            fields: vec![],
            form_defaults: Dictionary::new(),
            sources: 0,
        })
    }

    pub fn import(
        &mut self,
        src: &Document,
        selection: &[Selection],
        ctl: &dyn CancelCheck,
    ) -> Result<()> {
        self.import_indexed(&IndexedDocument::new(src), selection, ctl)
    }

    pub fn import_indexed(
        &mut self,
        source: &IndexedDocument<'_>,
        selection: &[Selection],
        ctl: &dyn CancelCheck,
    ) -> Result<()> {
        let src = source.doc;
        let pages = &source.pages;
        let mut imp = Import {
            doc: src,
            out: &mut self.doc,
            pages: &source.ids,
            mapped: HashMap::new(),
            pending: vec![],
        };
        for item in selection {
            let old = *pages.get(item.index).ok_or_else(|| error("页码超出范围"))?;
            let new = *self
                .pages
                .get(item.position)
                .ok_or_else(|| error("输出位置超出范围"))?;
            imp.mapped.entry(old).or_insert(new);
        }
        self.sources += 1;
        if self.sources == 1 {
            if let Ok(info) = src
                .trailer
                .get_deref(b"Info", src)
                .and_then(Object::as_dict)
            {
                let mut info = info.clone();
                imp.dict(&mut info, 0)?;
                let id = imp.out.add_object(info);
                imp.out.trailer.set("Info", id);
            }
        }
        let mut stack = Vec::new();
        for &(level, ref title, n) in &source.outlines {
            if let Some(&target) = pages.get(n - 1).and_then(|id| imp.mapped.get(id)) {
                let effective = level.min(stack.len() + 1);
                stack.truncate(effective.saturating_sub(1));
                stack.push(imp.out.add_bookmark(
                    Bookmark::new(title.clone(), [0.; 3], 0, target),
                    stack.last().copied(),
                ));
            }
        }
        let field_count = self.fields.len();
        for item in selection {
            ctl.check()?;
            let new = self.pages[item.position];
            let mut d = src
                .get_dictionary(pages[item.index])
                .map_err(error)?
                .clone();
            inherit(
                src,
                &mut d,
                &[b"MediaBox", b"CropBox", b"Resources", b"Rotate"],
            );
            let angle = d
                .get_deref(b"Rotate", src)
                .and_then(Object::as_i64)
                .unwrap_or(0);
            d.set(
                "Rotate",
                (angle.rem_euclid(360) + item.rotation).rem_euclid(360),
            );
            let anns = d.remove(b"Annots");
            imp.dict(&mut d, 0)?;
            let mut objects = vec![];
            if let Some(a) = anns {
                if let Ok(annots) = src.dereference(&a).and_then(|(_, o)| o.as_array()) {
                    objects = imp.import_page_annotations(annots, new, &mut self.fields)?;
                }
            }
            if !objects.is_empty() {
                d.set("Annots", objects);
            }
            d.set("Parent", self.root);
            imp.out.objects.insert(new, Object::Dictionary(d));
        }
        if self.fields.len() > field_count {
            if let Ok(form) = src
                .catalog()
                .and_then(|v| v.get_deref(b"AcroForm", src))
                .and_then(Object::as_dict)
            {
                for key in ["DA", "Q", "NeedAppearances"] {
                    if !self.form_defaults.has(key.as_bytes()) {
                        if let Ok(val) = form.get(key.as_bytes()) {
                            let mut v = val.clone();
                            imp.rewrite(&mut v, 0)?;
                            self.form_defaults.set(key, v);
                        }
                    }
                }
                if let Ok(src_dr) = form.get_deref(b"DR", src).and_then(Object::as_dict) {
                    let mut merged_dr = self
                        .form_defaults
                        .get(b"DR")
                        .and_then(Object::as_dict)
                        .cloned()
                        .unwrap_or_default();
                    for (cat, cat_obj) in src_dr.iter() {
                        if let Ok((_, Object::Dictionary(src_sub))) = src.dereference(cat_obj) {
                            let mut target_sub = merged_dr
                                .get(cat)
                                .and_then(Object::as_dict)
                                .cloned()
                                .unwrap_or_default();
                            for (res_name, res_val) in src_sub.iter() {
                                if !target_sub.has(res_name) {
                                    let mut cloned = res_val.clone();
                                    imp.rewrite(&mut cloned, 0)?;
                                    target_sub.set(res_name.clone(), cloned);
                                }
                            }
                            merged_dr.set(cat.clone(), Object::Dictionary(target_sub));
                        }
                    }
                    if !merged_dr.is_empty() {
                        self.form_defaults.set("DR", Object::Dictionary(merged_dr));
                    }
                }
            }
        }
        imp.flush(ctl)
    }

    pub fn put_image(
        &mut self,
        position: usize,
        img: image::RgbImage,
        w: f32,
        h: f32,
        jpeg: u8,
    ) -> Result<()> {
        let id = images::add_bitmap(&mut self.doc, img, w, h, Some(jpeg))?;
        let page = self
            .doc
            .objects
            .remove(&id)
            .ok_or_else(|| error("生成图像页失败"))?;
        self.doc.objects.insert(self.pages[position], page);
        self.doc
            .get_dictionary_mut(self.pages[position])
            .map_err(error)?
            .set("Parent", self.root);
        Ok(())
    }

    pub fn finish(mut self, name: &str) -> Result<Document> {
        if self
            .pages
            .iter()
            .any(|id| !self.doc.objects.contains_key(id))
        {
            return Err(error("输出页不完整"));
        }
        let n = self.pages.len() as i64;
        let kids: Vec<Object> = self.pages.into_iter().map(Object::Reference).collect();
        self.doc.objects.insert(
            self.root,
            Object::Dictionary(dictionary! {"Type"=>"Pages","Count"=>n,"Kids"=>kids}),
        );
        let mut catalog = dictionary! {"Type"=>"Catalog","Pages"=>self.root};
        if !self.fields.is_empty() {
            self.form_defaults.set("Fields", self.fields);
            catalog.set("AcroForm", self.doc.add_object(self.form_defaults));
        }
        if let Some(outline) = self.doc.build_outline() {
            catalog.set("Outlines", outline);
        }
        let id = self.doc.add_object(catalog);
        self.doc.trailer.set("Root", id);
        if self.sources != 1 || !self.doc.trailer.has(b"Info") {
            let info=self.doc.add_object(dictionary!{"Producer"=>lopdf::text_string("FileKit"),"Title"=>lopdf::text_string(name)});
            self.doc.trailer.set("Info", info);
        }
        Ok(self.doc)
    }
}
