use filekit_core::task_control::NoopCancel;
use filekit_pdf::{split, workbench, InputGuard, Job, Source};
use serde_json::{json, Value};
use std::path::Path;

#[test]
fn scan_review_checks_all_groups_before_writing_any_output() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/native");
    let guard = InputGuard::unguarded();
    let job = Job {
        guard: &guard,
        ctl: &NoopCancel,
        events: &(),
    };
    let output = tempfile::tempdir().unwrap();
    let run = |segments: Value, excluded: Value| {
        workbench::run(
            &json!({
                "files": [root.join("03-scan-markers.pdf")], "action":"segments",
                "options": {"output_dir": output.path(), "segments": segments, "excluded_pages": excluded}
            }),
            &job,
        )
    };
    for (segments, excluded) in [
        (json!([[0, 1], [2, 3], [4]]), json!([])),
        (json!([[0, 1], [2, 3], [5, 4]]), json!([])),
        (json!([[0, 1], [1, 2, 3, 4, 5]]), json!([])),
        (json!([[1, 3], [4, 5]]), json!([0, 2, 4])),
        (json!([[1, 3], [5]]), json!([0, 2, 4, 4])),
        (json!([[1, 3], [5]]), json!([0, 2, 4, 6])),
    ] {
        assert!(run(segments, excluded).is_err());
        assert_eq!(std::fs::read_dir(output.path()).unwrap().count(), 0);
    }
    let result = run(json!([[1, 3], [5]]), json!([0, 2, 4])).unwrap();
    assert_eq!(result["output_pages"], 3);
    assert_eq!(result["output_files"].as_array().unwrap().len(), 2);
}

#[test]
fn workbench_actions_and_split_modes() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/native");
    let guard = InputGuard::unguarded();
    let job = Job {
        guard: &guard,
        ctl: &NoopCancel,
        events: &(),
    };
    let output = tempfile::tempdir().unwrap();
    let run = |action: &str, paths: &[&str], mut options: Value| {
        let files: Vec<_> = paths.iter().map(|s| root.join(s)).collect();
        options["output_dir"] = json!(output.path());
        let res = workbench::run(
            &json!({"files":files,"action":action,"options":options}),
            &job,
        )
        .unwrap();
        assert_eq!(res["errors"], json!([]), "{res}");
        res
    };
    let front = ["01-front.pdf"];
    let pair = ["01-front.pdf", "02-back-reversed.pdf"];
    let inspected = run("inspect", &pair, json!({}));
    assert_eq!(
        inspected["sources"][0]["pages"].as_array().unwrap().len(),
        3
    );
    let thumbs = run(
        "thumbnails",
        &front,
        json!({"pages":[{"source":0,"index":2}]}),
    );
    assert!(thumbs["thumbnails"][0]["data_url"]
        .as_str()
        .unwrap()
        .starts_with("data:image/jpeg;base64,"));
    let blanks = run("detect_blank", &["04-blank-and-black.pdf"], json!({}));
    assert_eq!(
        blanks["candidates"].as_array().unwrap().len(),
        1,
        "{blanks}"
    );
    // 04-blank-and-black contains a heading, a blank, a black page and fine print.
    assert_eq!(blanks["candidates"][0]["index"], 1);
    for action in ["assemble", "compress", "interleave"] {
        let result = run(
            action,
            &pair,
            json!({"reverse_back":true,"filename":"测试"}),
        );
        let path = result["output_files"][0].as_str().unwrap();
        let src = Source::open(path, None, &guard, &NoopCancel).unwrap();
        assert_eq!(src.count, 6);
        let doc = src.document().unwrap();
        let expected = if action == "interleave" {
            "BACK ONE"
        } else {
            "FRONT TWO"
        };
        assert!(doc
            .pages()
            .get(1)
            .unwrap()
            .text()
            .unwrap()
            .all()
            .contains(expected));
    }
    for options in [
        json!({"output_mode":"chunks","chunk_pages":4}),
        json!({"output_mode":"source"}),
    ] {
        assert_eq!(
            run("assemble", &pair, options)["output_files"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }
    assert_eq!(
        run("segments", &front, json!({"segments":[[0,2],[1]]}))["output_files"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let source = ["06-chinese-scan.pdf"];
    let images = run("extract_images", &source, json!({}));
    assert_eq!(images["output_files"].as_array().unwrap().len(), 1);
    let raster = run(
        "export_images",
        &front,
        json!({"image_format":"jpeg","dpi":80}),
    );
    assert_eq!(raster["output_files"].as_array().unwrap().len(), 3);
    let ocr = run(
        "ocr",
        &source,
        json!({"ocr_text":true,"compression":"raster"}),
    );
    assert!(
        ocr["ocr_pages"][0]["text"]
            .as_str()
            .unwrap()
            .contains("工具箱"),
        "{ocr}"
    );
    let text = std::fs::read_to_string(ocr["text_files"][0].as_str().unwrap()).unwrap();
    assert!(text.contains("12345678"), "{text}");
    let file = root.join(front[0]);
    for (mode, expected) in [
        ("by_page_count", 3),
        ("by_file_size", 3),
        ("by_page_range", 2),
        ("by_bookmark", 2),
    ] {
        let params = json!({"pdf_paths":[file],"config":{"output_dir":output.path(),"mode":mode,"page_count":1,
            "page_ranges":"1-2,3","max_size":1,"size_unit":"KB","bookmark_level":1}});
        let plan = split::preview("pdf_split.preview_many", &params, &job).unwrap();
        let count = plan["plans"][file.to_str().unwrap()]["outputs"]
            .as_array()
            .unwrap()
            .len();
        assert_eq!(count, expected, "{plan}");
        let split = split::run(&params, &job).unwrap();
        assert_eq!(split["successful"], 1);
        assert_eq!(split["output_files"].as_array().unwrap().len(), count);
    }
    let bad = json!({"action":"assemble","files":[file],"options":{"output_dir":output.path(),"signatures":["stale"]}});
    assert!(workbench::run(&bad, &job).is_err());
}

fn make_jpeg(color: [u8; 3], w: u32, h: u32) -> Vec<u8> {
    let img = image::RgbImage::from_pixel(w, h, image::Rgb(color));
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85)
        .encode_image(&img)
        .unwrap();
    out
}

fn add_jpeg_xobject(doc: &mut lopdf::Document, jpg: Vec<u8>, w: u32, h: u32) -> lopdf::ObjectId {
    use lopdf::{dictionary, Stream};
    doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => w,
            "Height" => h,
            "ColorSpace" => "DeviceRGB",
            "BitsPerComponent" => 8,
            "Filter" => "DCTDecode",
        },
        jpg,
    ))
}

fn save_doc(doc: &mut lopdf::Document, path: &Path) {
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    std::fs::write(path, bytes).unwrap();
}

#[test]
fn extract_images_handles_nested_forms_cycles_smask_jpx_dedup_and_resume() {
    use lopdf::{dictionary, Document, Object, Stream};

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let jpg_a = make_jpeg([200, 30, 30], 48, 36);
    let jpg_b = make_jpeg([30, 160, 50], 40, 40);

    // 1. Nested Form XObject (2 levels deep) + direct image + repeated reference + cyclic Form XObject.
    let nested_pdf = dir.join("nested-mixed.pdf");
    {
        let mut doc = Document::with_version("1.7");
        let root = doc.new_object_id();
        let img_direct = add_jpeg_xobject(&mut doc, jpg_a.clone(), 48, 36);
        let img_nested = add_jpeg_xobject(&mut doc, jpg_b.clone(), 40, 40);

        let inner_form = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Form",
                "BBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
                "Resources" => dictionary! {
                    "XObject" => dictionary! { "ImInner" => img_nested }
                },
            },
            b"q 40 0 0 40 0 0 cm /ImInner Do Q".to_vec(),
        ));
        let outer_form = doc.new_object_id();
        let cycle_form = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Form",
                "BBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
                "Resources" => dictionary! {
                    "XObject" => dictionary! { "LoopBack" => outer_form }
                },
            },
            b"".to_vec(),
        ));
        doc.objects.insert(
            outer_form,
            Object::Stream(Stream::new(
                dictionary! {
                    "Type" => "XObject",
                    "Subtype" => "Form",
                    "BBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
                    "Resources" => dictionary! {
                        "XObject" => dictionary! { "FmInner" => inner_form, "FmCycle" => cycle_form }
                    },
                },
                b"/FmInner Do".to_vec(),
            )),
        );
        let c1 = doc.add_object(Stream::new(
            dictionary! {},
            b"q 48 0 0 36 10 10 cm /ImTop Do Q /FmOuter Do".to_vec(),
        ));
        let p1 = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => root,
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
            "Resources" => dictionary! {
                "XObject" => dictionary! { "ImTop" => img_direct, "FmOuter" => outer_form }
            },
            "Contents" => c1,
        });
        // Second page reuses the exact same direct image and outer form -> must deduplicate.
        let c2 = doc.add_object(Stream::new(
            dictionary! {},
            b"/ImTop Do /FmOuter Do".to_vec(),
        ));
        let p2 = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => root,
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
            "Resources" => dictionary! {
                "XObject" => dictionary! { "ImTop" => img_direct, "FmOuter" => outer_form }
            },
            "Contents" => c2,
        });
        doc.objects.insert(
            root,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Count" => 2,
                "Kids" => vec![p1.into(), p2.into()],
            }),
        );
        let catalog = doc.add_object(dictionary! {"Type" => "Catalog", "Pages" => root});
        doc.trailer.set("Root", catalog);
        save_doc(&mut doc, &nested_pdf);
    }

    let out1 = dir.join("out1");
    std::fs::create_dir_all(&out1).unwrap();
    let guard = InputGuard::unguarded();
    let job = Job {
        guard: &guard,
        ctl: &NoopCancel,
        events: &(),
    };
    let res = workbench::run(
        &json!({
            "action": "extract_images",
            "files": [nested_pdf],
            "options": {"output_dir": out1, "filename": "nested"}
        }),
        &job,
    )
    .unwrap();
    let files = res["output_files"].as_array().unwrap();
    assert_eq!(files.len(), 2, "must extract both direct and nested Form XObject images and deduplicate across pages: {res}");
    let extracted_bytes: Vec<Vec<u8>> = files
        .iter()
        .map(|f| std::fs::read(f.as_str().unwrap()).unwrap())
        .collect();
    assert!(extracted_bytes.contains(&jpg_a));
    assert!(extracted_bytes.contains(&jpg_b));

    // 2. Transparent image with /SMask preserves alpha channel (no white background flattening) + JP2 passthrough.
    let alpha_jpx_pdf = dir.join("alpha-jpx.pdf");
    let fake_jp2 = vec![
        0x00, 0x00, 0x00, 0x0C, 0x6A, 0x50, 0x20, 0x20, 0x0D, 0x0A, 0x87, 0x0A, 1, 2, 3, 4,
    ];
    {
        let mut doc = Document::with_version("1.7");
        let root = doc.new_object_id();
        let smask = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => 2,
                "Height" => 2,
                "ColorSpace" => "DeviceGray",
                "BitsPerComponent" => 8,
            },
            vec![0, 128, 255, 64],
        ));
        let rgb_with_alpha = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => 2,
                "Height" => 2,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8,
                "SMask" => smask,
            },
            vec![255, 0, 0, 0, 255, 0, 0, 0, 255, 10, 20, 30],
        ));
        let jpx_obj = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => 4,
                "Height" => 4,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8,
                "Filter" => "JPXDecode",
            },
            fake_jp2.clone(),
        ));
        let form = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Form",
                "BBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
                "Resources" => dictionary! {
                    "XObject" => dictionary! { "ImAlpha" => rgb_with_alpha, "ImJpx" => jpx_obj }
                },
            },
            b"/ImAlpha Do /ImJpx Do".to_vec(),
        ));
        let c = doc.add_object(Stream::new(dictionary! {}, b"/Fm Do".to_vec()));
        let p = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => root,
            "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
            "Resources" => dictionary! {
                "XObject" => dictionary! { "Fm" => form }
            },
            "Contents" => c,
        });
        doc.objects.insert(
            root,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Count" => 1,
                "Kids" => vec![p.into()],
            }),
        );
        let catalog = doc.add_object(dictionary! {"Type" => "Catalog", "Pages" => root});
        doc.trailer.set("Root", catalog);
        save_doc(&mut doc, &alpha_jpx_pdf);
    }

    let out2 = dir.join("out2");
    std::fs::create_dir_all(&out2).unwrap();
    let res2 = workbench::run(
        &json!({
            "action": "extract_images",
            "files": [alpha_jpx_pdf],
            "options": {"output_dir": out2, "filename": "alpha"}
        }),
        &job,
    )
    .unwrap();
    let out2_files: Vec<String> = res2["output_files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(out2_files.len(), 2, "{res2}");
    let png_path = out2_files.iter().find(|p| p.ends_with(".png")).unwrap();
    let jp2_path = out2_files.iter().find(|p| p.ends_with(".jp2")).unwrap();
    assert_eq!(std::fs::read(jp2_path).unwrap(), fake_jp2);
    let rgba = image::open(png_path).unwrap().into_rgba8();
    assert_eq!(rgba.dimensions(), (2, 2));
    assert_eq!(rgba.get_pixel(0, 0).0, [255, 0, 0, 0]);
    assert_eq!(rgba.get_pixel(1, 0).0, [0, 255, 0, 128]);
    assert_eq!(rgba.get_pixel(0, 1).0, [0, 0, 255, 255]);
    assert_eq!(rgba.get_pixel(1, 1).0, [10, 20, 30, 64]);

    // 3. Checkpoint resume reuses cached output without re-decoding & respects cancellation.
    let cached_hit = out1.join("already-done.jpg");
    std::fs::write(&cached_hit, b"cached").unwrap();
    struct CacheOne {
        cached_path: std::path::PathBuf,
    }
    impl filekit_pdf::output::Events for CacheOne {
        fn progress(&self, _: &str, _: usize, _: usize) {}
        fn cached(
            &self,
            _: &Path,
            unit: &str,
            _: &str,
        ) -> filekit_pdf::Result<Option<std::path::PathBuf>> {
            if unit.starts_with("image:0:") {
                Ok(Some(self.cached_path.clone()))
            } else {
                Ok(None)
            }
        }
    }
    let out3 = dir.join("out3");
    std::fs::create_dir_all(&out3).unwrap();
    let resume_job = Job {
        guard: &guard,
        ctl: &NoopCancel,
        events: &CacheOne {
            cached_path: cached_hit.clone(),
        },
    };
    let resumed = workbench::run(
        &json!({
            "action": "extract_images",
            "files": [nested_pdf],
            "options": {"output_dir": out3, "filename": "resumed"}
        }),
        &resume_job,
    )
    .unwrap();
    assert_eq!(resumed["output_files"].as_array().unwrap().len(), 2);
    assert_eq!(std::fs::read_dir(&out3).unwrap().count(), 0);
}

#[test]
fn lossless_compression_deduplicates_identical_streams_across_merged_sources() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let scan = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/native/06-chinese-scan.pdf");
    let copy2 = dir.join("scan-copy.pdf");
    std::fs::copy(&scan, &copy2).unwrap();
    let guard = InputGuard::unguarded();
    let job = Job {
        guard: &guard,
        ctl: &NoopCancel,
        events: &(),
    };
    let none_out = dir.join("none");
    let opt_out = dir.join("opt");
    std::fs::create_dir_all(&none_out).unwrap();
    std::fs::create_dir_all(&opt_out).unwrap();
    let r_none = workbench::run(
        &json!({
            "action": "assemble",
            "files": [&scan, &copy2],
            "options": {"output_dir": none_out, "filename": "merged", "compression": "none"}
        }),
        &job,
    )
    .unwrap();
    let r_opt = workbench::run(
        &json!({
            "action": "compress",
            "files": [&scan, &copy2],
            "options": {"output_dir": opt_out, "filename": "merged", "compression": "lossless"}
        }),
        &job,
    )
    .unwrap();
    let sz_none = r_none["bytes_after"].as_u64().unwrap();
    let sz_opt = r_opt["bytes_after"].as_u64().unwrap();
    assert!(
        sz_opt < sz_none * 7 / 10,
        "lossless stream dedup should significantly shrink merged duplicate images: opt={sz_opt} vs none={sz_none}"
    );
}

#[test]
fn non_raster_ocr_honors_user_rotation() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let img_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/native/05-chinese-scan.png");
    // Save a 90-degree rotated scan image as a PDF page; the user rotates it 270 deg in workbench to make it upright.
    let raw = image::open(&img_path).unwrap().to_rgb8();
    let sideways = image::imageops::rotate90(&raw);
    let sideways_png = dir.join("sideways.png");
    sideways.save(&sideways_png).unwrap();

    let guard = InputGuard::unguarded();
    let job = Job {
        guard: &guard,
        ctl: &NoopCancel,
        events: &(),
    };
    let out = dir.join("ocr-out");
    std::fs::create_dir_all(&out).unwrap();
    let res = workbench::run(
        &json!({
            "action": "ocr",
            "files": [sideways_png],
            "options": {
                "output_dir": out,
                "filename": "upright-ocr",
                "compression": "lossless",
                "ocr_text": true,
                "pages": [{"source": 0, "index": 0, "rotation": 270}]
            }
        }),
        &job,
    )
    .unwrap();
    let recognized = res["ocr_pages"][0]["text"]
        .as_str()
        .unwrap()
        .replace(' ', "");
    assert!(
        recognized.contains("工具箱") || recognized.contains("12345678"),
        "expected OCR to recognize text after applying workbench rotation=270: {recognized}"
    );
}

#[test]
fn extract_images_handles_raw_flate_and_nested_form_inline_images_without_duplicates() {
    use flate2::{write::ZlibEncoder, Compression};
    use image::{ImageFormat, RgbImage};
    use lopdf::{dictionary, Document, Object, Stream};
    use std::io::{Cursor, Write};

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    let make_jpg = |r: u8, g: u8, b: u8, w: u32, h: u32| -> Vec<u8> {
        let mut buf = Vec::new();
        let img = RgbImage::from_pixel(w, h, image::Rgb([r, g, b]));
        img.write_to(&mut Cursor::new(&mut buf), ImageFormat::Jpeg)
            .unwrap();
        buf
    };
    let make_flate_rgb = |r: u8, g: u8, b: u8, w: usize, h: usize| -> Vec<u8> {
        let mut raw = Vec::with_capacity(w * h * 3);
        for _ in 0..(w * h) {
            raw.extend_from_slice(&[r, g, b]);
        }
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&raw).unwrap();
        enc.finish().unwrap()
    };
    let save_doc = |doc: &mut Document, path: &Path| {
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        std::fs::write(path, bytes).unwrap();
    };

    let guard = InputGuard::unguarded();
    let job = Job {
        guard: &guard,
        ctl: &NoopCancel,
        events: &(),
    };

    // 1. Plain uncompressed inline image (`BI ... ID ... EI`).
    let raw_inline_pdf = dir.join("inline-raw.pdf");
    {
        let mut doc = Document::with_version("1.7");
        let root = doc.new_object_id();
        let mut content = b"q 40 0 0 30 10 10 cm\nBI /W 4 /H 3 /BPC 8 /CS /RGB ID ".to_vec();
        for _ in 0..12 {
            content.extend_from_slice(&[18, 190, 64]);
        }
        content.extend_from_slice(b"\nEI\nQ\n");
        let c = doc.add_object(Stream::new(dictionary! {}, content));
        let p = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => root,
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
            "Resources" => dictionary! {},
            "Contents" => c,
        });
        doc.objects.insert(
            root,
            Object::Dictionary(
                dictionary! {"Type" => "Pages", "Count" => 1, "Kids" => vec![p.into()]},
            ),
        );
        let catalog = doc.add_object(dictionary! {"Type" => "Catalog", "Pages" => root});
        doc.trailer.set("Root", catalog);
        save_doc(&mut doc, &raw_inline_pdf);
    }
    let out_raw = dir.join("out-raw");
    std::fs::create_dir_all(&out_raw).unwrap();
    let res_raw = workbench::run(
        &json!({"action": "extract_images", "files": [raw_inline_pdf], "options": {"output_dir": out_raw, "filename": "raw"}}),
        &job,
    )
    .unwrap();
    let raw_files = res_raw["output_files"].as_array().unwrap();
    assert_eq!(raw_files.len(), 1, "{res_raw}");
    let decoded_raw = image::open(raw_files[0].as_str().unwrap())
        .unwrap()
        .to_rgb8();
    assert_eq!(decoded_raw.dimensions(), (4, 3));
    assert_eq!(decoded_raw.get_pixel(2, 1).0, [18, 190, 64]);

    // 2. Flate-compressed inline image + direct JPEG XObject + nested Form XObject containing
    //    BOTH a nested JPEG XObject and a second distinct Flate-compressed inline image
    //    (plus repeated inline image on page 2 to verify dedup).
    let mixed_nested_pdf = dir.join("inline-nested-mixed.pdf");
    let jpg_direct = make_jpg(210, 40, 30, 24, 18);
    let jpg_nested = make_jpg(30, 80, 220, 20, 20);
    let flate_page_inline = make_flate_rgb(240, 180, 20, 16, 12);
    let flate_form_inline = make_flate_rgb(120, 40, 200, 10, 14);
    {
        let mut doc = Document::with_version("1.7");
        let root = doc.new_object_id();
        let im_direct = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Image",
                "Width" => 24, "Height" => 18,
                "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8, "Filter" => "DCTDecode",
            },
            jpg_direct.clone(),
        ));
        let im_nested = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Image",
                "Width" => 20, "Height" => 20,
                "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8, "Filter" => "DCTDecode",
            },
            jpg_nested.clone(),
        ));
        let mut inner_form_bytes = b"q 40 0 0 40 0 0 cm /ImNested Do Q\nq 30 0 0 30 50 0 cm\nBI /W 10 /H 14 /BPC 8 /CS /RGB /F /Fl ID\n".to_vec();
        inner_form_bytes.extend_from_slice(&flate_form_inline);
        inner_form_bytes.extend_from_slice(b"\nEI\nQ\n");
        let inner_form = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Form",
                "BBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
                "Resources" => dictionary! { "XObject" => dictionary! { "ImNested" => im_nested } },
            },
            inner_form_bytes,
        ));
        let outer_form = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Form",
                "BBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
                "Resources" => dictionary! { "XObject" => dictionary! { "InnerFm" => inner_form } },
            },
            b"/InnerFm Do".to_vec(),
        ));
        let mut p1_bytes = b"q 40 0 0 30 10 10 cm /ImDirect Do Q\nq 100 0 0 100 80 10 cm /OuterFm Do Q\nq 40 0 0 30 10 80 cm\nBI /W 16 /H 12 /BPC 8 /CS /RGB /F /Fl ID\n".to_vec();
        p1_bytes.extend_from_slice(&flate_page_inline);
        p1_bytes.extend_from_slice(b"\nEI\nQ\n");
        let c1 = doc.add_object(Stream::new(dictionary! {}, p1_bytes.clone()));
        let c2 = doc.add_object(Stream::new(dictionary! {}, p1_bytes));
        let resources = dictionary! {
            "XObject" => dictionary! { "ImDirect" => im_direct, "OuterFm" => outer_form }
        };
        let p1 = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => root,
            "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
            "Resources" => resources.clone(),
            "Contents" => c1,
        });
        let p2 = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => root,
            "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
            "Resources" => resources,
            "Contents" => c2,
        });
        doc.objects.insert(
            root,
            Object::Dictionary(
                dictionary! {"Type" => "Pages", "Count" => 2, "Kids" => vec![p1.into(), p2.into()]},
            ),
        );
        let catalog = doc.add_object(dictionary! {"Type" => "Catalog", "Pages" => root});
        doc.trailer.set("Root", catalog);
        save_doc(&mut doc, &mixed_nested_pdf);
    }

    let out_mix = dir.join("out-mix");
    std::fs::create_dir_all(&out_mix).unwrap();
    let res_mix = workbench::run(
        &json!({"action": "extract_images", "files": [mixed_nested_pdf], "options": {"output_dir": out_mix, "filename": "mix"}}),
        &job,
    )
    .unwrap();
    let mix_files: Vec<String> = res_mix["output_files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        mix_files.len(),
        4,
        "must extract direct JPG + nested Form JPG + page Flate inline + nested Form Flate inline (deduped across 2 pages): {res_mix}"
    );
    assert!(
        res_mix["warnings"].as_array().is_none_or(|a| a.is_empty()),
        "expected no warnings: {res_mix}"
    );
    let mut found_jpg_direct = false;
    let mut found_jpg_nested = false;
    let mut found_page_inline = false;
    let mut found_form_inline = false;
    for path in &mix_files {
        let bytes = std::fs::read(path).unwrap();
        if bytes == jpg_direct {
            found_jpg_direct = true;
        } else if bytes == jpg_nested {
            found_jpg_nested = true;
        } else {
            let img = image::open(path).unwrap().to_rgb8();
            if img.dimensions() == (16, 12) && img.get_pixel(8, 6).0 == [240, 180, 20] {
                found_page_inline = true;
            } else if img.dimensions() == (10, 14) && img.get_pixel(5, 7).0 == [120, 40, 200] {
                found_form_inline = true;
            }
        }
    }
    assert!(found_jpg_direct, "missing direct JPEG XObject");
    assert!(found_jpg_nested, "missing nested Form JPEG XObject");
    assert!(found_page_inline, "missing page-level Flate inline image");
    assert!(found_form_inline, "missing nested Form Flate inline image");
}

#[test]
fn extract_images_preserves_distinct_inline_shapes_with_identical_bytes_and_resumes_cleanly() {
    use flate2::{write::ZlibEncoder, Compression};
    use lopdf::{dictionary, Document, Object, Stream};
    use sha2::Digest;
    use std::io::Write;
    use std::sync::Mutex;

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let save_doc = |doc: &mut Document, path: &Path| {
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        std::fs::write(path, bytes).unwrap();
    };
    let make_flate_rgb = |raw: &[u8]| -> Vec<u8> {
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(raw).unwrap();
        enc.finish().unwrap()
    };

    // 1. Two inline images on the same page with identical flat pixel bytes (90*48 == 48*90)
    //    plus a duplicate of 90x48 (must dedup to 1) and a same-shape 90x48 with different pixels.
    let dual_pdf = dir.join("dual-shape.pdf");
    let raw_shared: Vec<u8> = (0..(90 * 48))
        .flat_map(|i| {
            [
                (i % 251) as u8,
                ((i * 3) % 251) as u8,
                ((i * 7) % 251) as u8,
            ]
        })
        .collect();
    let mut raw_other = raw_shared.clone();
    raw_other[0] ^= 0xFF;
    let flate_shared = make_flate_rgb(&raw_shared);
    let flate_other = make_flate_rgb(&raw_other);
    {
        let mut doc = Document::with_version("1.7");
        let root = doc.new_object_id();
        let mut content = Vec::new();
        // 90x48 shared
        content
            .extend_from_slice(b"q 90 0 0 48 10 10 cm\nBI /W 90 /H 48 /BPC 8 /CS /RGB /F /Fl ID\n");
        content.extend_from_slice(&flate_shared);
        content.extend_from_slice(b"\nEI\nQ\n");
        // 48x90 shared (identical flat bytes, different shape!)
        content.extend_from_slice(
            b"q 48 0 0 90 120 10 cm\nBI /W 48 /H 90 /BPC 8 /CS /RGB /F /Fl ID\n",
        );
        content.extend_from_slice(&flate_shared);
        content.extend_from_slice(b"\nEI\nQ\n");
        // Duplicate 90x48 shared (must deduplicate)
        content.extend_from_slice(
            b"q 90 0 0 48 10 120 cm\nBI /W 90 /H 48 /BPC 8 /CS /RGB /F /Fl ID\n",
        );
        content.extend_from_slice(&flate_shared);
        content.extend_from_slice(b"\nEI\nQ\n");
        // Distinct 90x48 with different pixels (must also extract)
        content.extend_from_slice(
            b"q 90 0 0 48 120 120 cm\nBI /W 90 /H 48 /BPC 8 /CS /RGB /F /Fl ID\n",
        );
        content.extend_from_slice(&flate_other);
        content.extend_from_slice(b"\nEI\nQ\n");

        let c = doc.add_object(Stream::new(dictionary! {}, content));
        let p = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => root,
            "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
            "Resources" => dictionary! {},
            "Contents" => c,
        });
        doc.objects.insert(
            root,
            Object::Dictionary(
                dictionary! {"Type" => "Pages", "Count" => 1, "Kids" => vec![p.into()]},
            ),
        );
        let catalog = doc.add_object(dictionary! {"Type" => "Catalog", "Pages" => root});
        doc.trailer.set("Root", catalog);
        save_doc(&mut doc, &dual_pdf);
    }

    let guard = InputGuard::unguarded();
    let job = Job {
        guard: &guard,
        ctl: &NoopCancel,
        events: &(),
    };

    let out_dual = dir.join("out-dual");
    std::fs::create_dir_all(&out_dual).unwrap();
    let res_dual = workbench::run(
        &json!({"action": "extract_images", "files": [dual_pdf], "options": {"output_dir": out_dual, "filename": "dual"}}),
        &job,
    )
    .unwrap();
    let dual_files: Vec<String> = res_dual["output_files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    let mut dims: Vec<(u32, u32)> = dual_files
        .iter()
        .map(|p| image::open(p).unwrap().to_rgb8().dimensions())
        .collect();
    dims.sort();
    assert_eq!(
        dims,
        vec![(48, 90), (90, 48), (90, 48)],
        "must output 48x90 + two distinct 90x48 while deduping repeated 90x48: {res_dual}"
    );
    // Verify exact decoded RGB pixel bytes of both 90x48 and 48x90 shapes.
    let img_48x90 = dual_files
        .iter()
        .map(|p| image::open(p).unwrap().to_rgb8())
        .find(|i| i.dimensions() == (48, 90))
        .unwrap();
    assert_eq!(img_48x90.as_raw(), &raw_shared);
    let imgs_90x48: Vec<_> = dual_files
        .iter()
        .map(|p| image::open(p).unwrap().to_rgb8())
        .filter(|i| i.dimensions() == (90, 48))
        .collect();
    assert!(imgs_90x48.iter().any(|i| i.as_raw() == &raw_shared));
    assert!(imgs_90x48.iter().any(|i| i.as_raw() == &raw_other));

    // 2. Nested Form XObject containing 32x20 and 20x32 with identical bytes + direct 40x60.
    let form_pdf = dir.join("shape-in-form.pdf");
    let raw_form: Vec<u8> = (0..(32 * 20))
        .flat_map(|i| [(i % 199) as u8, ((i * 5) % 199) as u8, 90u8])
        .collect();
    let raw_direct: Vec<u8> = vec![44u8; 40 * 60 * 3];
    let flate_form = make_flate_rgb(&raw_form);
    let flate_direct = make_flate_rgb(&raw_direct);
    {
        let mut doc = Document::with_version("1.7");
        let root = doc.new_object_id();
        let mut form_bytes = Vec::new();
        form_bytes
            .extend_from_slice(b"q 32 0 0 20 0 0 cm\nBI /W 32 /H 20 /BPC 8 /CS /RGB /F /Fl ID\n");
        form_bytes.extend_from_slice(&flate_form);
        form_bytes.extend_from_slice(b"\nEI\nQ\n");
        form_bytes
            .extend_from_slice(b"q 20 0 0 32 40 0 cm\nBI /W 20 /H 32 /BPC 8 /CS /RGB /F /Fl ID\n");
        form_bytes.extend_from_slice(&flate_form);
        form_bytes.extend_from_slice(b"\nEI\nQ\n");
        let fm = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Form",
                "BBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
                "Resources" => dictionary! {},
            },
            form_bytes,
        ));
        let im_direct = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Image",
                "Width" => 40, "Height" => 60,
                "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8, "Filter" => "FlateDecode",
            },
            flate_direct,
        ));
        let c = doc.add_object(Stream::new(
            dictionary! {},
            b"q 100 0 0 100 0 0 cm /Fm0 Do Q\nq 40 0 0 60 120 0 cm /Im0 Do Q\n".to_vec(),
        ));
        let p = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => root,
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "Fm0" => fm, "Im0" => im_direct } },
            "Contents" => c,
        });
        doc.objects.insert(
            root,
            Object::Dictionary(
                dictionary! {"Type" => "Pages", "Count" => 1, "Kids" => vec![p.into()]},
            ),
        );
        let catalog = doc.add_object(dictionary! {"Type" => "Catalog", "Pages" => root});
        doc.trailer.set("Root", catalog);
        save_doc(&mut doc, &form_pdf);
    }

    let out_form = dir.join("out-form");
    std::fs::create_dir_all(&out_form).unwrap();
    let res_form = workbench::run(
        &json!({"action": "extract_images", "files": [form_pdf], "options": {"output_dir": out_form, "filename": "form"}}),
        &job,
    )
    .unwrap();
    let mut form_dims: Vec<(u32, u32)> = res_form["output_files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| {
            image::open(v.as_str().unwrap())
                .unwrap()
                .to_rgb8()
                .dimensions()
        })
        .collect();
    form_dims.sort();
    assert_eq!(form_dims, vec![(20, 32), (32, 20), (40, 60)], "{res_form}");

    // 3. Checkpoint resume: seed completed unit ONLY for `90x48` shared image, re-run
    //    `dual-shape.pdf`, verify `90x48` is reused without rewriting while `48x90` (same flat
    //    pixels, different shape!) and the second `90x48` are written cleanly with distinct keys.
    let out_resume = dir.join("out-resume");
    std::fs::create_dir_all(&out_resume).unwrap();
    let sample_90x48 = dual_files
        .iter()
        .find(|p| {
            let img = image::open(p).unwrap().to_rgb8();
            img.dimensions() == (90, 48) && img.as_raw() == &raw_shared
        })
        .unwrap();
    let seeded_90x48 = out_resume.join("dual_s1_p1_inline_1.png");
    std::fs::copy(sample_90x48, &seeded_90x48).unwrap();
    let rgba_shared = image::open(&seeded_90x48).unwrap().to_rgba8();
    let shared_rgba_hash = hex::encode(&sha2::Sha256::digest(rgba_shared.as_raw())[..10]);
    let expected_90x48_unit = format!("image:0:inline:90x48:{shared_rgba_hash}");
    let expected_48x90_unit = format!("image:0:inline:48x90:{shared_rgba_hash}");

    struct ResumeOneShape {
        cached_unit: String,
        cached_path: std::path::PathBuf,
        seen_units: Mutex<Vec<String>>,
    }
    impl filekit_pdf::output::Events for ResumeOneShape {
        fn progress(&self, _: &str, _: usize, _: usize) {}
        fn cached(
            &self,
            _: &Path,
            unit: &str,
            _: &str,
        ) -> filekit_pdf::Result<Option<std::path::PathBuf>> {
            self.seen_units.lock().unwrap().push(unit.to_string());
            if unit == self.cached_unit {
                Ok(Some(self.cached_path.clone()))
            } else {
                Ok(None)
            }
        }
    }

    let events = ResumeOneShape {
        cached_unit: expected_90x48_unit.clone(),
        cached_path: seeded_90x48.clone(),
        seen_units: Mutex::new(Vec::new()),
    };
    let resumed_job = Job {
        guard: &guard,
        ctl: &NoopCancel,
        events: &events,
    };
    let res_resume = workbench::run(
        &json!({"action": "extract_images", "files": [dual_pdf], "options": {"output_dir": out_resume, "filename": "dual"}}),
        &resumed_job,
    )
    .unwrap();
    let seen_units = events.seen_units.lock().unwrap().clone();
    assert!(
        seen_units.contains(&expected_90x48_unit),
        "expected 90x48 checkpoint key: {seen_units:?}"
    );
    assert!(
        seen_units.contains(&expected_48x90_unit),
        "expected distinct 48x90 checkpoint key: {seen_units:?}"
    );
    let resume_files: Vec<String> = res_resume["output_files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        resume_files.len(),
        3,
        "resume must yield all 3 unique images without duplicates: {res_resume}"
    );
    assert!(
        resume_files.contains(&seeded_90x48.to_string_lossy().into_owned()),
        "resume must reuse already-completed 90x48 output"
    );
    let mut resume_dims: Vec<(u32, u32)> = resume_files
        .iter()
        .map(|p| image::open(p).unwrap().to_rgb8().dimensions())
        .collect();
    resume_dims.sort();
    assert_eq!(resume_dims, vec![(48, 90), (90, 48), (90, 48)]);
    // Confirm exactly 3 files exist in `out_resume` (no duplicate extra file written).
    assert_eq!(std::fs::read_dir(&out_resume).unwrap().count(), 3);
}
