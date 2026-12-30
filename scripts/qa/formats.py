"""Optional independent review of native exports. No user documents are read."""

from __future__ import annotations

import argparse
from pathlib import Path
import tempfile

import pymupdf as fitz
from PIL import Image, ImageDraw, ImageOps

from . import oracle as bridge
from .scale import Worker, ROOT


def identities(paths):
    return {str(path): bridge.file_identity(path) for path in paths}


def image_oracle(folder):
    # Compare each byte stream with Pillow, including disposal rules, page order,
    # orientation and alpha composition. A skipped animation frame is a failure.
    a, b, c = (Image.new("RGB", (40, 24), colour) for colour in ("red", "green", "blue"))
    for name, opts in [
        ("动画.gif", {}),
        ("动画.webp", {"lossless": True}),
        ("动画.png", {}),
        ("带封面的动画.png", {"default_image": True}),
        ("彩色扫描.tiff", {"compression": "tiff_lzw"}),
    ]:
        a.save(folder / name, save_all=True, append_images=[b, c], duration=200, loop=0, **opts)
    im = Image.new("1", (41, 25))
    ImageDraw.Draw(im).rectangle((5, 3, 30, 20), fill=1)
    im.save(folder / "传真.tif", compression="group4", save_all=True, append_images=[ImageOps.invert(im)])
    a.convert("CMYK").save(folder / "印刷.tif")
    b.convert("LA").save(folder / "灰度透明.tif")
    Image.new("RGBA", (24, 30), (255, 0, 0, 85)).save(folder / "透明.png")
    exif = Image.Exif()
    exif[274] = 6
    c.save(folder / "相机.jpg", exif=exif)
    a.save(folder / "位图.bmp")
    output = {}
    for file in sorted(folder.iterdir()):
        reference = []
        with Image.open(file) as im:
            for n in range(getattr(im, "n_frames", 1)):
                im.seek(n)
                rgba = ImageOps.exif_transpose(im).convert("RGBA")
                pixels = Image.new("RGB", rgba.size, "white")
                pixels.paste(rgba, mask=rgba.getchannel("A"))
                reference.append(pixels)
        output[file] = reference
    return output


def review_images(worker, output):
    folder = worker.folder / "图像输入"
    folder.mkdir()
    refs = image_oracle(folder)
    paths = list(refs)
    ack = worker.client.request(
        "pdf_tools.run",
        dict(
            files=list(map(str, paths)),
            action="inspect",
            options={"partial_inspect": True},
            _input_identities=identities(paths),
        ),
    )
    inspect = worker.client.wait_for_task(ack["task_id"])["result"]
    errors = list(inspect.get("errors", []))
    by_name = {item["name"]: item for item in inspect.get("sources", [])}
    valid = []
    for file, frames in refs.items():
        src = by_name.get(file.name)
        if not src:
            errors.append(f"{file.name}: missing")
            continue
        if src["page_count"] != len(frames):
            errors.append(f"{file.name}: got {src['page_count']}, expected {len(frames)}")
        else:
            valid.append(file)
    if valid:
        merged = worker.run(
            "images.assemble",
            "pdf_tools.run",
            dict(
                files=list(map(str, valid)),
                action="assemble",
                options={"output_dir": str(output), "filename": "图像合并"},
                _input_identities=identities(valid),
                _output_identities=identities([output]),
            ),
        )
        with fitz.open(merged["output_files"][0]) as doc:
            assert len(doc) == sum(len(refs[path]) for path in valid)
            i = 0
            for file in valid:
                for ref in refs[file]:
                    pix = doc[i].get_pixmap()
                    i += 1
                    if (pix.width, pix.height) != ref.size:
                        errors.append(f"{file.name}: expected {ref.size}, got {pix.width}x{pix.height}")
                        continue
                    for x, y in [(1, 1), (ref.width // 2, ref.height // 2), (ref.width - 2, ref.height - 2)]:
                        expected = ref.getpixel((x, y))
                        got = pix.pixel(x, y)
                        if max(abs(a - b) for a, b in zip(expected, got)) > 5:
                            errors.append(f"{file.name}: pixel mismatch {got}, expected {expected}")
                            break
    assert not errors, errors
    print("PASS image order, dimensions and colours", len(paths), "files", i, "pages")


def review_pdf(worker, output):
    def execute(action, files, **options):
        return worker.run(
            action,
            "pdf_tools.run",
            dict(
                action=action,
                files=list(map(str, files)),
                _input_identities=identities(files),
                _output_identities=identities([output]),
                options=dict(filename=action, output_dir=str(output), **options),
            ),
        )

    original = worker.folder / "合同与目录.pdf"
    with fitz.open() as doc:
        for n in range(4):
            page = doc.new_page(width=400, height=560)
            page.insert_text((15, 35), f"Page {n + 1}")
        doc.set_metadata({"title": "Archive 2026"})
        doc.set_toc([[1, "合同", 1], [2, "签名", 2], [1, "封底", 4]])
        page = doc[0]
        page.insert_link(
            {"kind": fitz.LINK_GOTO, "from": fitz.Rect(40, 95, 200, 145), "page": 3, "to": fitz.Point(20, 30)}
        )
        page.insert_link(
            {"kind": fitz.LINK_URI, "from": fitz.Rect(40, 175, 200, 200), "uri": "https://example.com/"}
        )
        page.add_text_annot((190, 235), "Review")
        field = fitz.Widget()
        field.field_type = fitz.PDF_WIDGET_TYPE_TEXT
        field.field_name = "signer"
        field.field_value = "Alice"
        field.rect = fitz.Rect(30, 275, 240, 305)
        page.add_widget(field)
        doc.save(original, deflate=True)
    compressed = execute(
        "compress",
        [original],
        compression="lossless",
        pages=[{"source": 0, "index": i, "rotation": 90 if i == 1 else 0} for i in (3, 0, 1)],
    )
    with fitz.open(compressed["output_files"][0]) as doc:
        assert not doc.is_repaired
        assert doc.metadata["title"] == "Archive 2026"
        assert [p.get_text().splitlines()[0] for p in doc] == ["Page 4", "Page 1", "Page 2"]
        assert doc[2].rotation == 90
        assert doc.get_toc() == [[1, "合同", 2], [2, "签名", 3], [1, "封底", 1]], doc.get_toc()
        page = doc[1]
        assert [link.get("page", link.get("uri")) for link in page.get_links()] == [
            0,
            "https://example.com/",
        ], page.get_links()
        assert [(w.field_name, w.field_value) for w in page.widgets()] == [("signer", "Alice")]
        assert [a.info["content"] for a in page.annots()] == ["Review"]
    no_target = execute("assemble", [original], pages=[{"source": 0, "index": 0}])
    with fitz.open(no_target["output_files"][0]) as doc:
        assert [link["uri"] for link in doc[0].get_links()] == ["https://example.com/"]
    print(
        "PASS Chinese bookmarks, links, removal of dangling destinations, form, annotation, metadata and rotation"
    )
    samples = ROOT / "tests/fixtures/native"
    duplex = execute(
        "interleave", [samples / "01-front.pdf", samples / "02-back-reversed.pdf"], reverse_back=True
    )
    with fitz.open(duplex["output_files"][0]) as doc:
        assert [p.get_text().splitlines()[0] for p in doc] == [
            f"{side} {number}" for number in ("ONE", "TWO", "THREE") for side in ("FRONT", "BACK")
        ]
    scan = samples / "07-hybrid-scan.pdf"
    ocr = execute("ocr", [scan], ocr_text=True, language="chi_sim+eng", dpi=160)
    txt = Path(ocr["text_files"][0]).read_text("utf-8-sig")
    with fitz.open(scan) as src, fitz.open(ocr["output_files"][0]) as doc:
        assert src[0].get_pixmap().samples == doc[0].get_pixmap().samples
        for value in (txt, doc[0].get_text()):
            compact = "".join(value.split())
            assert (
                compact.count("ARCHIVEHEADER") == 1 and "文件工具箱" in compact and "12345678" in compact
            ), value
        assert len(doc[0].get_images()) == len(src[0].get_images())
    print("PASS duplex, hybrid OCR with original heading, searchable Chinese and identical rendered pixels")


def review_detectors(worker):
    import random

    rng = random.Random(271)
    sample = worker.folder / "参考标记.pdf"
    with fitz.open() as doc:
        page = doc.new_page(width=220, height=280)
        for _ in range(80):
            x, y = rng.randrange(180), rng.randrange(240)
            page.draw_rect(
                fitz.Rect(x, y, x + rng.randrange(5, 26), y + rng.randrange(5, 28)),
                color=(0, 0, 0),
                fill=(0.3, 0.3, 0.3) if rng.randrange(2) else None,
            )
        doc.new_page(width=220, height=280)
        doc.save(sample)

    def markers(file, reference=None, **options):
        result = worker.run(
            options["detection_mode"],
            "scan_split.scan_only",
            dict(
                pdf_path=str(file),
                reference_image_path=str(reference) if reference else "",
                options=options,
                _input_identities=identities([file] + ([reference] if reference else [])),
            ),
        )
        return result["marker_pages"], result["performance_stats"]

    matches, stats = markers(
        sample,
        sample,
        detection_mode="feature",
        dpi=180,
        use_roi=True,
        reference_roi=[20, 20, 495, 635],
        feature_strict=True,
    )
    assert matches == [0] and stats["feature_hits"] == 1, (matches, stats)
    _, qr, _ = bridge._create_scan_fixture(worker.folder)
    matches, stats = markers(qr, detection_mode="qrcode", qrcode_no_decode=True, dpi=96, qrcode_skip_pages=1)
    assert matches == [0, 2] and stats["pages_skipped"] == 2, (matches, stats)
    matches, stats = markers(
        qr,
        detection_mode="auto",
        qrcode_text_contains="__not_present__",
        qrcode_dpi_retries=2,
        auto_detect_feature=False,
        auto_detect_stamp=False,
        dpi=96,
    )
    assert matches == [] and stats["dpi_fallback_attempts"] == 2, (matches, stats)
    print("PASS strict feature ROI, QR presence-only, page skipping and automatic retry limit")


def review_mixed_scan(worker, output):
    """Read the actual exported pages independently, including adjacent separators."""
    from hashlib import sha256

    folder = worker.folder / "混合标记"
    folder.mkdir()
    qr, _, _ = bridge._create_scan_fixture(folder)
    file = folder / "合订本.pdf"
    stamps = {0, 3, 4}
    codes = {0, 2, 4, 6}
    with fitz.open() as source:
        for i in range(8):
            page = source.new_page(width=420, height=595)
            page.insert_text((42, 300), f"CONTRACT-{i:02d}")
            if i in stamps:
                page.draw_circle((75, 92), 31, color=(0.86, 0.05, 0.05), width=4)
            if i in codes:
                page.insert_image(fitz.Rect(195, 40, 393, 238), filename=str(qr))
        source.save(file)
    digest = sha256(file.read_bytes()).hexdigest()
    for mode, expected in [("any", stamps | codes), ("all", stamps & codes)]:
        result = worker.run(
            f"mixed.{mode}", "scan_split.scan_only",
            dict(
                pdf_path=str(file), file_signature=digest, _input_identities=identities([file]),
                options=dict(
                    detection_mode="auto", auto_match=mode, auto_detect_feature=False,
                    auto_detect_stamp=True, auto_detect_qrcode=True, dpi=144,
                    qrcode_text_contains="scan-smoke", qrcode_dpi_retries=0,
                ),
            ),
        )
        assert result["marker_pages"] == sorted(expected), result["marker_pages"]
        assert result["file_signature"] == digest
        for row in result["marker_evidence"]:
            if mode == "all":
                assert {hit["kind"] for hit in row["hits"]} == {"stamp", "qrcode"}
            for hit in row["hits"]:
                x, y, w, h = hit["bbox"]
                cx, cy = x + w / 2, y + h / 2
                aim = (75 / 420, 92 / 595) if hit["kind"] == "stamp" else (294 / 420, 139 / 595)
                assert abs(cx - aim[0]) < 0.04 and abs(cy - aim[1]) < 0.04, (hit, aim)

    # Each of the following hand-reviewed partitions is intentionally different.
    # The first combines two groups into one, the second excludes
    # adjacent markers, and the last assigns a marker to the previous document.
    plans = [
        ("手工合并", [[0, 1, 2, 3], [4, 5], [6, 7]], []),
        ("排除标记", [[1], [5], [7]], sorted(stamps | codes)),
        ("归入上份", [[0], [1, 2], [3], [4], [5, 6], [7]], []),
    ]
    for name, segments, excluded in plans:
        result = worker.run(
            name, "pdf_tools.run",
            dict(
                action="segments", files=[str(file)],
                _input_identities=identities([file]), _output_identities=identities([output]),
                options=dict(
                    signatures=[digest], filename=name, output_dir=str(output),
                    segments=segments, excluded_pages=excluded, compression="lossless",
                ),
            ),
        )
        assert not result.get("errors") and len(result["output_files"]) == len(segments), result
        for path, group in zip(result["output_files"], segments):
            with fitz.open(path) as actual:
                assert not actual.is_repaired
                assert [p.get_text().strip() for p in actual] == [f"CONTRACT-{i:02d}" for i in group]
    assert sha256(file.read_bytes()).hexdigest() == digest
    print("PASS mixed stamp/QR, any/all, normalized locations, twelve outputs and unchanged source")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument(
        "executable", nargs="?", type=Path, default=ROOT / "target/release/file-toolbox-tauri.exe"
    )
    args = ap.parse_args()
    args.executable = args.executable.resolve()
    with tempfile.TemporaryDirectory(prefix="FileKit-文档复核-") as root:
        folder = Path(root)
        output = folder / "导出"
        output.mkdir()
        worker = Worker(args, folder, {})
        try:
            review_images(worker, output)
            review_pdf(worker, output)
            review_detectors(worker)
            review_mixed_scan(worker, output)
        finally:
            worker.close()


if __name__ == "__main__":
    main()
