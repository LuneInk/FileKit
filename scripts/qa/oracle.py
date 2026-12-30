"""Independent file and RPC checks for the FileKit Rust worker.

Optional QA dependencies are isolated from the product and its build.
"""

from __future__ import annotations

import json
import os
import queue
import secrets
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path
from typing import Any, TextIO

import numpy as np
import pymupdf as fitz
import zxingcpp
from PIL import Image, ImageOps


READY_TIMEOUT_SECONDS = 30
SHUTDOWN_TIMEOUT_SECONDS = 10
TASK_TIMEOUT_SECONDS = 120


def file_identity(path: Path) -> dict[str, str]:
    st = path.stat()
    dev = st.st_dev & 0xFFFFFFFF if os.name == "nt" else st.st_dev
    return {
        "dev": str(dev),
        "ino": str(st.st_ino),
        "size": str(st.st_size),
        "mtime_ns": str(st.st_mtime_ns),
        "canonical": str(path.resolve()),
    }


class EngineProtocol:
    def __init__(self, process: subprocess.Popen[str], token: str) -> None:
        self.process = process
        self.token = token
        self.next_request_id = 1
        self.messages: queue.Queue[dict[str, Any] | None] = queue.Queue()
        self.backlog: list[dict[str, Any]] = []
        self.stdout_thread = threading.Thread(
            target=self._read_stdout,
            args=(process.stdout,),
            daemon=True,
        )
        self.stdout_thread.start()

    def _read_stdout(self, stream: TextIO | None) -> None:
        if stream is None:
            self.messages.put(None)
            return
        try:
            for line in stream:
                message = json.loads(line)
                if not isinstance(message, dict):
                    raise RuntimeError(f"engine wrote non-object JSON: {message!r}")
                self.messages.put(message)
        except Exception as exc:
            self.messages.put({"_protocol_error": str(exc)})
        self.messages.put(None)

    def _next_message(self, deadline: float) -> dict[str, Any]:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError("timed out waiting for engine protocol message")
        try:
            message = self.messages.get(timeout=remaining)
        except queue.Empty as exc:
            raise TimeoutError("timed out waiting for engine protocol message") from exc
        if message is None:
            raise RuntimeError(f"engine exited before responding (exit code {self.process.poll()})")
        if "_protocol_error" in message:
            raise RuntimeError(f"engine protocol read failed: {message['_protocol_error']}")
        return message

    def _wait_for_message(self, deadline: float, predicate) -> dict[str, Any]:
        for index, message in enumerate(self.backlog):
            if predicate(message):
                return self.backlog.pop(index)
        while True:
            message = self._next_message(deadline)
            if predicate(message):
                return message
            self.backlog.append(message)

    def wait_for_ready(self) -> None:
        deadline = time.monotonic() + READY_TIMEOUT_SECONDS
        self._wait_for_message(deadline, lambda message: message.get("method") == "ready")

    def request(self, method: str, params: dict[str, Any] | None = None) -> Any:
        if self.process.stdin is None:
            raise RuntimeError("engine stdin is unavailable")
        request_id = self.next_request_id
        self.next_request_id += 1
        request = {
            "jsonrpc": "2.0",
            "id": request_id,
            "method": method,
            "params": params or {},
            "auth": self.token,
        }
        self.process.stdin.write(json.dumps(request, ensure_ascii=False) + "\n")
        self.process.stdin.flush()

        deadline = time.monotonic() + READY_TIMEOUT_SECONDS
        message = self._wait_for_message(deadline, lambda message: message.get("id") == request_id)
        if "error" in message:
            raise RuntimeError(f"{method} failed: {message['error']}")
        return message.get("result")

    def wait_for_task(self, task_id: str) -> dict[str, Any]:
        deadline = time.monotonic() + TASK_TIMEOUT_SECONDS

        def is_task_notification(message: dict[str, Any]) -> bool:
            params = message.get("params")
            return (
                message.get("method") in {"task.progress", "task.log", "task.complete", "task.state", "task.warning"}
                and isinstance(params, dict)
                and params.get("task_id") == task_id
            )

        while True:
            message = self._wait_for_message(deadline, is_task_notification)
            if message.get("method") == "task.complete":
                return message["params"]


def _drain(stream: TextIO | None) -> None:
    if stream is not None:
        for _ in stream:
            pass


def cleanup_process(process: subprocess.Popen[str] | None) -> None:
    if process is None:
        return
    try:
        if process.poll() is None:
            try:
                # Closing the request stream lets the Rust worker flush its journal before exit.
                if process.stdin is not None:
                    process.stdin.close()
                process.wait(timeout=SHUTDOWN_TIMEOUT_SECONDS)
            except (OSError, subprocess.TimeoutExpired):
                process.kill()
                process.wait(timeout=SHUTDOWN_TIMEOUT_SECONDS)
    finally:
        for stream in (process.stdin, process.stdout, process.stderr):
            if stream is not None:
                try:
                    stream.close()
                except Exception:
                    pass


def _engine_path() -> Path:
    if len(sys.argv) != 2:
        raise SystemExit("Usage: python -m scripts.qa.oracle <path-to-file-toolbox-tauri.exe>")
    executable = Path(sys.argv[1]).resolve()
    if not executable.is_file():
        raise FileNotFoundError(f"engine executable not found: {executable}")
    return executable


def _create_scan_fixture(temporary_path: Path) -> tuple[Path, Path, Path]:
    qr_barcode = zxingcpp.create_barcode("tauri-scan-smoke", zxingcpp.BarcodeFormat.QRCode)
    qr_raw = zxingcpp.write_barcode_to_image(qr_barcode, scale=6)
    qr_gray = np.asarray(qr_raw, dtype=np.uint8)
    qr_path = temporary_path / "qr-marker.png"
    ImageOps.expand(Image.fromarray(qr_gray), border=40, fill=255).save(qr_path)

    pdf_path = temporary_path / "scan-fixture.pdf"
    doc = fitz.open()
    try:
        page1 = doc.new_page(width=400, height=400)
        page1.insert_image(fitz.Rect(80, 80, 320, 320), filename=str(qr_path))
        page2 = doc.new_page(width=400, height=400)
        page2.insert_text((40, 80), "Body page 1")
        page3 = doc.new_page(width=400, height=400)
        page3.insert_image(fitz.Rect(80, 80, 320, 320), filename=str(qr_path))
        page4 = doc.new_page(width=400, height=400)
        page4.insert_text((40, 80), "Body page 2")
        doc.save(str(pdf_path))
    finally:
        doc.close()

    output_directory = temporary_path / "scan-out"
    output_directory.mkdir(parents=True, exist_ok=True)
    return qr_path, pdf_path, output_directory


def _create_ocr_fixture(temporary_path: Path) -> Path:
    ocr_image = temporary_path / "ocr-fixture.png"
    with fitz.open() as doc:
        page = doc.new_page(width=460, height=145)
        page.insert_text((20, 87), "TAURI OCR SMOKE 2026", fontsize=31)
        page.get_pixmap(dpi=144).save(ocr_image)
    return ocr_image


def main() -> None:
    executable = _engine_path()
    process: subprocess.Popen[str] | None = None
    with tempfile.TemporaryDirectory(prefix="file-toolbox-tauri-smoke-") as temporary_directory:
        try:
            temporary_path = Path(temporary_directory)
            data_dir = temporary_path / "appdata"
            data_dir.mkdir(parents=True, exist_ok=True)
            qr_path, scan_pdf_path, output_directory = _create_scan_fixture(temporary_path)
            ocr_image_path = _create_ocr_fixture(temporary_path)

            pdf_path = temporary_path / "one-page.pdf"
            with fitz.open() as blank:
                blank.new_page(width=72, height=72)
                blank.save(pdf_path)

            workbench_out = temporary_path / "workbench-out"
            workbench_out.mkdir(parents=True, exist_ok=True)
            rename_out = temporary_path / "rename-out"
            rename_out.mkdir(parents=True, exist_ok=True)

            environment = os.environ.copy()
            token = secrets.token_urlsafe(32)
            environment["FILE_TOOLBOX_ENGINE_TOKEN"] = token
            environment["FILE_TOOLBOX_PREVIEW_ENGINE"] = "0"
            environment["APPDATA"] = str(data_dir)
            environment["LOCALAPPDATA"] = str(data_dir)
            environment.pop("PYTHONPATH", None)
            environment.pop("PYTHONHOME", None)

            process = subprocess.Popen(
                [str(executable), "--engine-worker"],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                encoding="utf-8",
                errors="strict",
                bufsize=1,
                shell=False,
                env=environment,
            )
            threading.Thread(target=_drain, args=(process.stderr,), daemon=True).start()
            protocol = EngineProtocol(process, token)
            protocol.wait_for_ready()

            ping = protocol.request("ping")
            if ping.get("pong") is not True:
                raise RuntimeError(f"ping did not return pong: {ping!r}")

            validation = protocol.request(
                "pdf_split.validate",
                {
                    "pdf_path": str(pdf_path),
                    "_input_identities": {str(pdf_path): file_identity(pdf_path)},
                },
            )
            if validation.get("valid") is not True or validation.get("page_count") != 1:
                raise RuntimeError(f"pdf validation failed: {validation!r}")

            # PDF Workbench inspect + offline OCR check + OCR export
            inspect_ack = protocol.request(
                "pdf_tools.run",
                {
                    "action": "inspect",
                    "files": [str(pdf_path), str(ocr_image_path)],
                    "options": {"compact_inspect": True},
                    "_input_identities": {
                        str(pdf_path): file_identity(pdf_path),
                        str(ocr_image_path): file_identity(ocr_image_path),
                    },
                },
            )
            inspect_complete = protocol.wait_for_task(inspect_ack["task_id"])
            ocr_info = inspect_complete.get("result", {}).get("ocr", {})
            if inspect_complete.get("ok") is not True or ocr_info.get("available") is not True:
                raise RuntimeError(f"workbench inspect/OCR availability failed: {inspect_complete!r}")

            ocr_ack = protocol.request(
                "pdf_tools.run",
                {
                    "action": "ocr",
                    "files": [str(ocr_image_path)],
                    "options": {
                        "output_dir": str(workbench_out),
                        "filename": "smoke-ocr",
                        "language": "eng",
                        "ocr_text": True,
                    },
                    "_input_identities": {str(ocr_image_path): file_identity(ocr_image_path)},
                    "_output_identities": {str(workbench_out): file_identity(workbench_out)},
                },
            )
            ocr_complete = protocol.wait_for_task(ocr_ack["task_id"])
            ocr_result = ocr_complete.get("result", {})
            if ocr_complete.get("ok") is not True or not ocr_result.get("output_files"):
                raise RuntimeError(f"workbench OCR failed: {ocr_complete!r}")
            recognized_text = " ".join(ocr_result.get("recognized_text") or []).upper()
            if "TAURI" not in recognized_text and "SMOKE" not in recognized_text:
                raise RuntimeError(f"OCR text unexpected: {recognized_text!r}")

            # Presets round-trip
            saved_preset = protocol.request(
                "presets.save",
                {"scope": "workbench", "name": "TauriSmoke", "settings": {"dpi": 150}},
            )
            listed_presets = protocol.request("presets.list", {"scope": "workbench"})
            if not any(item.get("id") == saved_preset.get("id") for item in listed_presets):
                raise RuntimeError(f"preset list missing saved preset: {listed_presets!r}")
            protocol.request("presets.delete", {"scope": "workbench", "id": saved_preset["id"]})

            # Rename execute + undo
            renamed = protocol.request(
                "rename.execute",
                {
                    "files": [str(pdf_path)],
                    "rules": [{"type": "insert_text", "text": "tauri_", "position": "前缀"}],
                    "save_method": "copy",
                    "output_dir": str(rename_out),
                    "_input_identities": {str(pdf_path): file_identity(pdf_path)},
                    "_output_identities": {str(rename_out): file_identity(rename_out)},
                },
            )
            if renamed.get("successful") != 1 or not renamed.get("undo_token"):
                raise RuntimeError(f"rename execute failed: {renamed!r}")
            undone = protocol.request("rename.undo", {"undo_token": renamed["undo_token"]})
            if undone.get("failed"):
                raise RuntimeError(f"rename undo failed: {undone!r}")

            # Check exact on-disk names for all UTF-16 buffer alignments, not just RPC success.
            case_dir = temporary_path / "原地重命名"
            case_dir.mkdir()
            sample = case_dir / "sample.txt"
            sample.write_bytes(b"retain me")
            for stem in ["SAMPLE", *("预览 图片文件核对🗂" + "x" * n for n in range(8))]:
                changed = protocol.request("rename.execute", {
                    "files": [str(sample)],
                    "rules": [{"type": "uniform_name", "base_name": stem}],
                    "save_method": "overwrite", "output_dir": "",
                    "_input_identities": {str(sample): file_identity(sample)},
                })
                if not changed.get("undo_token") or os.listdir(case_dir) != [stem + ".txt"]:
                    raise RuntimeError(f"unexpected overwrite result: {changed!r}")
                restored = protocol.request("rename.undo", {"undo_token": changed["undo_token"]})
                if restored.get("failed") or os.listdir(case_dir) != [sample.name] or sample.read_bytes() != b"retain me":
                    raise RuntimeError(f"overwrite undo failed: {restored!r}")

            other = case_dir / "second.txt"
            other.write_bytes(b"second")
            batch = {"files": [str(sample), str(other)], "save_method": "overwrite", "output_dir": "",
                     "_input_identities": {str(p): file_identity(p) for p in (sample, other)},
                     "rules": [{"type": "uniform_name", "base_name": "合同"}]}
            blocked = protocol.request("rename.execute", batch)
            if blocked.get("failed") != 2 or blocked.get("undo_token") or not (sample.exists() and other.exists()):
                raise RuntimeError(f"conflicting batch partially applied: {blocked!r}")
            batch["rules"].append({"type": "insert_number", "start": 7, "step": 2, "digits": 3})
            numbered = protocol.request("rename.execute", batch)
            if not numbered.get("undo_token") or sorted(os.listdir(case_dir)) != ["合同007.txt", "合同009.txt"]:
                raise RuntimeError(f"numbered batch failed: {numbered!r}")
            undone = protocol.request("rename.undo", {"undo_token": numbered["undo_token"]})
            if undone.get("failed") or sample.read_bytes() != b"retain me" or other.read_bytes() != b"second":
                raise RuntimeError(f"numbered batch undo failed: {undone!r}")

            # Scan split preview + probe + scan_only + execute_async
            reference_preview = protocol.request(
                "scan_split.preview_reference",
                {
                    "reference_image_path": str(qr_path),
                    "_input_identities": {str(qr_path): file_identity(qr_path)},
                },
            )
            if reference_preview.get("ok") is not True or not reference_preview.get("data_url"):
                raise RuntimeError(f"scan reference preview failed: {reference_preview!r}")

            scan_options = {"detection_mode": "qrcode", "qrcode_text_contains": "tauri-scan-smoke"}
            scan_identities = {
                str(scan_pdf_path): file_identity(scan_pdf_path),
                str(qr_path): file_identity(qr_path),
            }
            probe = protocol.request(
                "scan_split.probe_page",
                {
                    "pdf_path": str(scan_pdf_path),
                    "reference_image_path": str(qr_path),
                    "page_index": 0,
                    "options": scan_options,
                    "_input_identities": scan_identities,
                },
            )
            probe_complete = protocol.wait_for_task(probe["task_id"])
            if probe_complete.get("ok") is not True or not probe_complete.get("result", {}).get("marked"):
                raise RuntimeError(f"scan probe failed: {probe_complete!r}")

            quick_scan = protocol.request(
                "scan_split.scan_only",
                {
                    "pdf_path": str(scan_pdf_path),
                    "reference_image_path": str(qr_path),
                    "page_limit": 4,
                    "options": scan_options,
                    "_input_identities": scan_identities,
                },
            )
            quick_scan_complete = protocol.wait_for_task(quick_scan["task_id"])
            marker_pages = quick_scan_complete.get("result", {}).get("marker_pages")
            if quick_scan_complete.get("ok") is not True or not marker_pages:
                raise RuntimeError(f"quick scan failed: {quick_scan_complete!r}")

            execution = protocol.request(
                "scan_split.execute_async",
                {
                    "pdf_path": str(scan_pdf_path),
                    "reference_image_path": str(qr_path),
                    "output_dir": str(output_directory),
                    "options": scan_options,
                    "_input_identities": scan_identities,
                    "_output_identities": {str(output_directory): file_identity(output_directory)},
                },
            )
            execution_complete = protocol.wait_for_task(execution["task_id"])
            output_files = execution_complete.get("result", {}).get("output_files", [])
            if execution_complete.get("ok") is not True or not output_files or not all(
                Path(output_file).is_file() for output_file in output_files
            ):
                raise RuntimeError(f"scan execution failed: {execution_complete!r}")

            assert execution_complete["result"]["marker_pages"] == [0, 2]
            assert len(output_files) == 2
            for index, path in enumerate(output_files, start=1):
                with fitz.open(path) as split:
                    assert len(split) == 2 and not split.is_repaired
                    assert split[0].get_images()
                    assert "Body page " + str(index) in split[1].get_text()

            # Tasks list & history records populated
            tasks_listing = protocol.request("tasks.list", {})
            if tasks_listing.get("storage_error") or not tasks_listing.get("tasks"):
                raise RuntimeError(f"tasks.list failed: {tasks_listing!r}")
            history_listing = protocol.request("history.get", {"count": 50, "current_session": False})
            if not history_listing.get("records"):
                raise RuntimeError(f"history.get returned no records: {history_listing!r}")

            shutdown = protocol.request("shutdown")
            if not shutdown:
                raise RuntimeError("shutdown returned an empty response")
            if process.stdin is not None:
                process.stdin.close()
            exit_code = process.wait(timeout=SHUTDOWN_TIMEOUT_SECONDS)
            if exit_code != 0:
                raise RuntimeError(f"engine exited with code {exit_code}")

            print(
                json.dumps(
                    {
                        "ready": True,
                        "pong": True,
                        "pdf_valid": True,
                        "page_count": 1,
                        "workbench_ocr": True,
                        "presets": True,
                        "rename_undo": True,
                        "rename_overwrite_roundtrip": True,
                        "rename_preflight_and_numbering": True,
                        "scan_preview": True,
                        "scan_probe": True,
                        "scan_quick": True,
                        "scan_execution": True,
                        "tasks_journal": True,
                        "history": True,
                    },
                    separators=(",", ":"),
                )
            )
        finally:
            cleanup_process(process)


if __name__ == "__main__":
    main()
