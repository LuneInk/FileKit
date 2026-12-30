"""Reproduce the long-document scan, review and export checks on Windows.

Run python -m scripts.qa.long_scan --pages 3000 --export --report report.json
or add --modes eco smart performance mt gpu both for independent worker runs.
--input reuses a synthetic PDF and its JSON truth map, without regenerating it.
The worker and all exported PDFs are isolated in a fresh temporary directory.
"""

from __future__ import annotations

import argparse
import hashlib
import io
import json
from functools import lru_cache
from pathlib import Path
import tempfile
from time import perf_counter

import numpy as np
from PIL import Image, ImageDraw, ImageFilter, ImageFont, ImageOps
import pymupdf as fitz
import zxingcpp as zxing

from .scale import ROOT, Worker, bridge

SIZE = (1160, 1640)
GAPS = (3, 5, 2, 4, 6, 1, 5, 4, 3, 7)
STRESS_GAPS = (1, 1, 1, 1, 2, 1, 1, 2, 1, 1, 1, 3)
MODES = ("smart", "eco", "performance", "mt", "gpu", "both", "cpu")


@lru_cache(maxsize=3)
def font(size):
    try:
        return ImageFont.truetype("msyhbd.ttc" if size == 30 else "msyh.ttc", size)
    except OSError:
        return ImageFont.load_default(size=size)


@lru_cache(maxsize=15)
def sheet(seed):
    image = Image.new("RGB", SIZE, (251, 250, 248))
    draw = ImageDraw.Draw(image)
    gray = (40, 40, 40)
    draw.text((407, 91), "文件处理测试 · 业务明细单", gray, font=font(30), anchor="mm")
    draw.text((64, 175), "模拟样本    收件编号  MX-2026    日期  2026/12/20    经办部门  统计组",
              gray, font=font(16))
    draw.text((68, 244), "编号          项目名称                      数量                  项目代码"
              "                   单价                   备注", gray, font=font(20))
    for i in range(25 + seed % 6):
        y = 292 + 33 * i
        if i % 2 == 0:
            draw.rectangle((59, y - 2, 1099, y + 28), fill=(239, 238, 236))
        draw.text((69, y), f"{i:02}            文件整理 第 {i} 项              {i + seed * 50:04}"
                  f"                 FN-{seed:03}-{i:04}                  100.00             已确认资料齐全",
                  font=font(20), fill=(38 + seed % 9,) * 3)
    draw.rectangle((55, 230, 1100, 1305), outline=(35, 35, 35), width=1)
    for x in [162, 406, 579, 809, 934]:
        draw.line((x, 230, x, 1305), fill=(69, 69, 69))
    draw.text((70, 1360), "复核签字                     日期                               汇总", "black", font=font(20))
    if seed % 3 == 0:
        draw.text((413, 1550), "内部测试样本 · 红色页脚", (173, 52, 64), font=font(16))
    return image


def put_qr(image, index, k, stress):
    side = (170, 102, 51, 90, 127, 122, 66, 123, 138, 112, 90, 142)[k % 12] if stress else (155, 99, 131, 101)[k % 4]
    code = zxing.create_barcode(f"FileKit-{index:04}", zxing.BarcodeFormat.QRCode)
    pixels = np.asarray(zxing.write_barcode_to_image(code, scale=8))
    qr = Image.fromarray(pixels).convert("L").resize((side, side), Image.Resampling.LANCZOS)
    if (stress and k % 12 in (3, 8)) or (not stress and k % 14 == 4):
        qr = ImageOps.invert(qr)
    if stress and k % 12 in (5, 8, 10):
        qr = qr.point(lambda p: int(165 + p * 0.28))
    if stress and k % 12 in (7, 8):
        qr = qr.filter(ImageFilter.GaussianBlur(0.95))
    x, y = [(116, 1445), (992, 130), (976, 1441), (186, 128)][k % 4]
    angle = (0, 3, 5, -4, 15, -5, 90, 0, 2, 180, 4, 270)[k % 12] if stress else (0, -3, 5, 0)[k % 4]
    qr = qr.rotate(angle, resample=Image.Resampling.BICUBIC, fillcolor=249, expand=True)
    image.paste(qr, (x - qr.width // 2, y - qr.height // 2))


def put_stamp(draw, k, stress):
    x, y = [(858, 1436), (170, 1440), (979, 1450), (756, 1446)][k % 4]
    colors = [(195, 26, 21), (207, 56, 40), (223, 83, 74), (227, 119, 115), (223, 60, 85), (227, 30, 20)]
    red = colors[k % 6 if stress else k % 3]
    r = [76, 68, 82, 72, 75, 69][k % 6]
    draw.ellipse((x - r, y - r, x + r, y + r), outline=red, width=6)
    draw.text((x, y), "测试用章", anchor="mm", font=font(20), fill=red)
    if k % 4 == 2:
        draw.line((x - 114, y + 14, x + 94, y + 12), fill="black", width=2)


def generate(target, n, stress):
    rng = np.random.default_rng(2305)
    gaps = STRESS_GAPS if stress else GAPS
    truth = {}
    next_marker = 0
    with fitz.open() as doc:
        for i in range(n):
            image = sheet(i % 15).copy()
            draw = ImageDraw.Draw(image)
            draw.text((45, 38), f"SHEET  {i:05}", fill=(88, 88, 88), font=font(16))
            if i == next_marker:
                j = len(truth)
                truth[i] = "stamp" if j % 2 == 0 else "qrcode"
                if j % 2:
                    put_qr(image, i, j // 2, stress)
                else:
                    put_stamp(draw, j // 2, stress)
                next_marker += gaps[j % len(gaps)]
            if stress or i % 20 == 2:
                image = image.rotate([0, 1, -1.5, 0.5, -0.25][i % 5],
                                     resample=Image.Resampling.BILINEAR, fillcolor=(250, 250, 250))
            if stress or i % 13 == 0:
                noise = rng.normal(0, 3.0, size=SIZE[::-1]).astype("int16")
                values = np.array(image, dtype="int16") + noise[:, :, None]
                image = Image.fromarray(np.clip(values, 0, 255).astype("uint8"))
            buf = io.BytesIO()
            image.save(buf, "JPEG", quality=83)
            page = doc.new_page(width=595, height=842)
            page.insert_image(page.rect, stream=buf.getvalue())
            page.insert_text((22, 830), f"Invoice # {i:05}", fontsize=8)
            if i % 200 == 199:
                print("generated", i + 1, flush=True)
        doc.save(target, deflate=True)
    sheet.cache_clear()
    target.with_suffix(".json").write_text(json.dumps(truth), encoding="utf8")
    return truth


def review_fixture(target):
    """Generate the WebView2 review fixture, including one damaged code."""
    if target.exists():
        raise FileExistsError(target)
    with fitz.open() as doc:
        for i in range(6):
            page = doc.new_page(width=600, height=800)
            page.insert_text((38, 64), f"FileKit / Sample {i + 1}", fontsize=18)
            if i in (0, 1, 4):
                # The two wide seals fall on opposite sides of the aspect gate.
                width = {0: 55, 1: 118, 4: 113}[i]
                page.draw_rect((260, 540, 260 + width, 590), color=(0.85, 0.04, 0.08), width=4)
            if i in (2, 3):
                code = zxing.create_barcode(f"FILEKIT-TEST-{i:04}", zxing.BarcodeFormat.QRCode)
                pixels = np.asarray(zxing.write_barcode_to_image(code, scale=10)).copy()
                if i == 2:
                    start = int(pixels.shape[0] * 0.44)
                    pixels[start:-40, start:-40] = 255
                data = io.BytesIO()
                Image.fromarray(pixels).save(data, "PNG")
                page.insert_image((80, 190, 290, 400), stream=data.getvalue())
        doc.save(target, deflate=True, no_new_id=True)


def image_digests(page):
    return [
        hashlib.sha256(page.parent.xref_stream_raw(info[0])).digest()
        for info in page.get_images()
    ]


def export_and_check(worker, source, scan, grants, exclude):
    markers = scan["marker_pages"]
    total = scan["total_pages"]
    edges = sorted(set([0, *markers, total]))
    excluded = set(markers) if exclude else set()
    segments = [[i for i in range(start, end) if i not in excluded]
                for start, end in zip(edges, edges[1:])]
    segments = [group for group in segments if group]
    out = worker.folder / "export"
    out.mkdir()
    result = worker.run("export", "pdf_tools.run", {
        "files": [str(source)], "_input_identities": grants, "action": "segments",
        "_output_identities": {str(out): bridge.file_identity(out)},
        "options": {
            "signatures": [scan["file_signature"]], "segments": segments,
            "excluded_pages": sorted(excluded), "filename": "批量回归",
            "output_dir": str(out), "compression": "none", "ocr": False,
        },
    })
    outputs = result["output_files"]
    assert not result["errors"] and not result.get("cancelled"), result["errors"]
    assert len(outputs) == len(set(outputs)) == len(segments)
    start = perf_counter()
    checked = 0
    with fitz.open(source) as original:
        for path, group in zip(outputs, segments):
            with fitz.open(path) as doc:
                assert len(doc) == len(group) and not doc.is_repaired
                for page, index in zip(doc, group):
                    assert f"Invoice # {index:05}" in page.get_text(), (path, index)
                    assert image_digests(page) == image_digests(original[index]), (path, index)
                    checked += 1
    assert checked + len(excluded) == total
    worker.report.update(groups=len(outputs), verified_pages=checked, excluded=len(excluded),
                         verify_seconds=round(perf_counter() - start, 3))


def run(worker, source, expected, mode, args):
    grants = {str(source): bridge.file_identity(source)}
    base = {"pdf_path": str(source), "_input_identities": grants}
    start = perf_counter()
    validation = worker.client.request("pdf_split.validate", {**base, "scan_source": True})
    worker.record("validation", start)
    assert validation.get("valid") and validation["page_count"] == args.pages, validation
    signature = validation["signature"]
    if args.check_reference:
        start = perf_counter()
        reference = worker.client.request("scan_split.preview_reference", {
            "reference_image_path": str(source), "verify_only": True,
            "reference_signature": signature, "_input_identities": grants,
        })
        assert reference.get("ok") and reference["reference_signature"] == signature
        worker.record("reference", start)
    options = {
        "performance_mode": mode if mode in ("smart", "performance", "eco") else "custom",
        "enable_multithread": mode in ("mt", "both"), "enable_gpu": mode in ("gpu", "both"),
        "detection_mode": "auto", "auto_match": "any", "auto_detect_stamp": True,
        "auto_detect_qrcode": True, "auto_detect_feature": False,
        "qrcode_precheck": not args.deep, "qrcode_dpi_retries": 1, "qrcode_max_attempts": 144,
        "dpi": args.dpi, "qrcode_skip_pages": 0, "marker_as_first_page": True,
    }
    result = worker.run("scan", "scan_split.scan_only", {**base, "options": options, "file_signature": signature})
    stats = result["performance_stats"]
    markers = result["marker_pages"]
    hints = result.get("suspect_pages", [])
    worker.report.update(stats=stats, mode=mode, hints=len(hints), markers=len(markers),
                         hint_sample=hints[:10])
    assert not result["output_files"] and result["file_signature"] == signature
    assert result["total_pages"] == stats["pages_scanned"] == args.pages
    assert stats["pages_skipped"] == 0 and stats["markers_found"] == len(expected)
    assert markers == sorted(expected), (set(expected) - set(markers), set(markers) - set(expected))
    actual = [(e["page_index"], h["kind"]) for e in result["marker_evidence"] for h in e["hits"]]
    assert actual == sorted(expected.items()), "Unexpected marker order or detector"
    assert all(set(p) == {"page_index", "reason"} and 0 <= p["page_index"] < args.pages
               and p["reason"] in ("qr_undecoded", "stamp_borderline", "stamp_weak", "stamp_frame", "feature_borderline")
               for p in hints)
    assert all("FileKit-" not in json.dumps(hit) for hit in result["marker_evidence"])
    assert all(a["page_index"] < b["page_index"] for a, b in zip(hints, hints[1:]))
    print(mode, "markers", len(markers), "hints", len(hints), "workers", stats["threads"],
          "in flight", stats["peak_in_flight"], "GPU passes", stats["gpu_passes"], flush=True)
    if args.export:
        export_and_check(worker, source, result, grants, args.exclude)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--executable", type=Path, default=ROOT / "target/release/file-toolbox-tauri.exe")
    parser.add_argument("--pages", type=int, default=240)
    parser.add_argument("--dpi", type=int, default=220)
    parser.add_argument("--modes", nargs="+", choices=MODES, default=["smart"])
    parser.add_argument("--input", type=Path, help="existing generated raster PDF with adjacent .json truth")
    parser.add_argument("--stress", action="store_true", help="generate tiny, faint and rotated markers")
    parser.add_argument("--deep", action="store_true", help="disable the QR precheck")
    parser.add_argument("--export", action="store_true")
    parser.add_argument("--exclude", action="store_true")
    parser.add_argument("--check-reference", action="store_true")
    parser.add_argument("--report", type=Path)
    args = parser.parse_args()
    if not 1 <= args.pages <= 10000 or not 72 <= args.dpi <= 600:
        parser.error("expected 1..10000 pages and 72..600 DPI")
    if args.input and args.stress:
        parser.error("--stress is only for generated samples")
    if args.exclude and not args.export:
        parser.error("--exclude requires --export")
    if args.report and args.report.exists():
        parser.error("choose a new path for --report")
    bridge.TASK_TIMEOUT_SECONDS = 3600
    with tempfile.TemporaryDirectory(prefix="filekit-scan-", dir=ROOT / "target") as tmp:
        root = Path(tmp)
        if args.input:
            source = args.input.resolve(strict=True)
            data = json.loads(source.with_suffix(".json").read_text(encoding="utf8"))
            expected = {int(p): kind for p, kind in data.items()}
        else:
            source = root / "scan.pdf"
            expected = generate(source, args.pages, args.stress)
        report = {"pages": args.pages, "bytes": source.stat().st_size, "dpi": args.dpi,
                  "precheck": not args.deep, "runs": []}
        for index, mode in enumerate(args.modes):
            folder = root / f"run-{index}"
            folder.mkdir()
            metrics = {}
            worker = Worker(args, folder, metrics)
            try:
                run(worker, source, expected, mode, args)
                report["runs"].append(metrics)
            finally:
                worker.close()
    if args.report:
        with args.report.open("x", encoding="utf8") as output:
            json.dump(report, output, ensure_ascii=False, indent=2)


if __name__ == "__main__":
    main()
