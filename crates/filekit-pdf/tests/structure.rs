use filekit_core::task_control::NoopCancel;
use filekit_pdf::{
    assemble::{bookmarks, Assembler, Selection},
    overlay, source, InputGuard, Source,
};
use lopdf::{dictionary, Bookmark, Document, Object};
use std::path::Path;
#[test]
fn import_sparse_reordered_pages_with_forms_and_destinations() {
    let mut raw = Document::with_version("1.7");
    let root = raw.new_object_id();
    let mut pages = vec![];
    for _ in 0..6 {
        pages.push(raw.add_object(dictionary! {"Type"=>"Page","Parent"=>root}));
    }
    let link = |to| dictionary! {"Subtype"=>"Link","Dest"=>vec![Object::Reference(to),Object::Name(b"Fit".to_vec())]};
    let goto = raw.add_object(link(pages[5]));
    let gone = raw.add_object(link(pages[2]));
    let entry=raw.add_object(dictionary!{"Type"=>"Annot","Subtype"=>"Widget","FT"=>"Tx","T"=>Object::string_literal("Name"),"V"=>Object::string_literal("confirmed")});
    raw.get_dictionary_mut(pages[0])
        .unwrap()
        .set("Annots", vec![goto.into(), gone.into(), entry.into()]);
    let kids = pages
        .iter()
        .copied()
        .map(Object::Reference)
        .collect::<Vec<_>>();
    raw.objects.insert(root,Object::Dictionary(dictionary!{"Type"=>"Pages","MediaBox"=>vec![0.into(),0.into(),300.into(),400.into()],"Count"=>6,"Kids"=>kids}));
    raw.add_bookmark(Bookmark::new("结尾".into(), [0.; 3], 0, pages[5]), None);
    let outline = raw.build_outline().unwrap();
    let catalog = raw.add_object(dictionary! {"Type"=>"Catalog","Pages"=>root,"Outlines"=>outline});
    raw.trailer.set("Root", catalog);
    let mut merged = Assembler::new(4).unwrap();
    let sel = [(5, 90), (0, 0), (0, 180), (5, 270)]
        .into_iter()
        .enumerate()
        .map(|(position, (index, rotation))| Selection {
            position,
            index,
            rotation,
        })
        .collect::<Vec<_>>();
    merged.import(&raw, &sel, &NoopCancel).unwrap();
    let mut a = merged.finish("组合").unwrap();
    let mut bytes = vec![];
    a.save_to(&mut bytes).unwrap();
    let doc = Document::load_mem(&bytes).unwrap();
    assert_eq!(bookmarks(&doc), vec![(1, "结尾".to_string(), 1)]);
    let ids = doc.get_pages();
    for (i, degree) in [90, 0, 180, 270].iter().enumerate() {
        assert_eq!(
            doc.get_dictionary(ids[&(i as u32 + 1)])
                .unwrap()
                .get(b"Rotate")
                .unwrap()
                .as_i64()
                .unwrap(),
            *degree
        );
    }
    for i in [2, 3] {
        let annotations = doc.get_page_annotations(ids[&i]).unwrap();
        assert_eq!(annotations.len(), 2);
        assert_eq!(
            annotations[0].get(b"Dest").unwrap().as_array().unwrap()[0]
                .as_reference()
                .unwrap(),
            ids[&1]
        );
        assert_eq!(
            annotations[1].get(b"V").unwrap().as_str().unwrap(),
            b"confirmed"
        );
        assert_eq!(
            annotations[1].get(b"P").unwrap().as_reference().unwrap(),
            ids[&i]
        );
    }
}
#[test]
fn mixed_page_searchable_without_visual_changes() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/native/07-hybrid-scan.pdf");
    let src = Source::open(
        path.to_str().unwrap(),
        None,
        &InputGuard::unguarded(),
        &NoopCancel,
    )
    .unwrap();
    let mut doc = src.structure().unwrap();
    let reader = src.document().unwrap();
    let page = reader.pages().get(0).unwrap();
    let original = source::render(&page, 144, None).unwrap();
    let (lines, _) =
        overlay::recognize(&page, &original, "chi_sim+eng", false, &NoopCancel).unwrap();
    let mut layer = overlay::TextLayer::default();
    let id = doc.get_pages()[&1];
    layer.add(&mut doc, id, &original, 0, &lines).unwrap();
    layer.finish(&mut doc).unwrap();
    let mut bytes = vec![];
    doc.save_to(&mut bytes).unwrap();
    let out = source::pdfium()
        .unwrap()
        .load_pdf_from_byte_slice(&bytes, None)
        .unwrap();
    let p = out.pages().get(0).unwrap();
    let s = p.text().unwrap().all().replace(' ', "");
    assert!(s.contains("文件工具箱") && s.contains("12345678"), "{s}");
    assert_eq!(s.matches("ARCHIVE").count(), 1, "{s}");
    assert!(source::render(&p, 144, None).unwrap() == original);
}
