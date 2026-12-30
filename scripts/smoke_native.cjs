'use strict';
// Launch the native worker from a clean directory, without Python or the developer PATH.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const { Worker, grants, executable, fixtures } = require('./native_worker.cjs');

function verifyLoadedModules(exe, pid) {
  const { execFileSync } = require('node:child_process');
  const { vcNames } = require('./setup_native_deps.cjs');
  const files = execFileSync(
    'powershell.exe',
    [
      '-NoProfile',
      '-NonInteractive',
      '-Command',
      '[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false); (Get-Process -Id ' +
        pid +
        ' -ErrorAction Stop).Modules.FileName',
    ],
    { encoding: 'utf8', windowsHide: true },
  )
    .trim()
    .toLowerCase()
    .split(/\r?\n/);
  const base = path.dirname(exe);
  for (const name of [...vcNames, 'assets/native/pdfium.dll', 'assets/native/onnxruntime.dll']) {
    assert.ok(
      files.includes(path.join(base, name).toLowerCase()),
      'Module not loaded from packaged directory: ' + name,
    );
  }
}

async function smoke(exe, checkModules = false) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'FileKit-原生验收-'));
  const out = path.join(dir, '导出');
  fs.mkdirSync(out);
  const sample = (name) => path.join(fixtures, name);
  const pdf = sample('03-scan-markers.pdf');
  const source = sample('05-chinese-scan.png');
  const preview = new Worker(exe, dir, true);
  try {
    await preview.ready;
    await assert.rejects(preview.request('rename.execute', {}));
    const result = await preview.task('pdf_tools.run', {
      files: [pdf],
      action: 'inspect',
      options: {},
      ...grants([pdf]),
    });
    assert.equal(result.sources[0].page_count, 6);
    assert.equal(result.ocr.available, true);
    const thumb = await preview.task('pdf_tools.run', {
      files: [pdf],
      action: 'thumbnails',
      options: { pages: [{ source: 0, index: 3 }], signatures: [result.sources[0].signature] },
      ...grants([pdf]),
    });
    assert.match(thumb.thumbnails[0].data_url, /^data:image\/jpeg;base64,/);
    const invalid = await preview.request('pdf_tools.run', {
      files: [pdf],
      action: 'thumbnails',
      options: { pages: [{ source: 0, index: 0 }], signatures: ['0'.repeat(64)] },
      ...grants([pdf]),
    });
    const failure = await preview.done(invalid.task_id);
    assert.equal(failure.ok, false);
    assert.equal(failure.result, undefined);
    assert.match(failure.error, /变化|快照/);
    const edits = await Promise.all(
      Array.from({ length: 12 }, (_, i) =>
        preview.request('scan_split.preview_reference', {
          reference_image_path: source,
          roi: [0, 0, 200 + i * 25, 200],
          nfeatures: 150,
          ...grants([source]),
        }),
      ),
    );
    assert.ok(edits.every((result) => result.ok || result.cancelled));
    assert.equal(edits.at(-1).ok, true);
    assert.match(edits.at(-1).data_url, /^data:image\/png;base64,/);
    assert.ok(edits.at(-1).keypoints_total > 0);
    assert.ok(edits.at(-1).keypoints_in_roi <= edits.at(-1).keypoints_total);
    const plain = await preview.request('scan_split.preview_reference', {
      reference_image_path: source, show_keypoints: false, ...grants([source]),
    });
    assert.ok(plain.ok);
    assert.equal(plain.keypoints_total, 0);
    assert.notEqual(plain.data_url, edits.at(-1).data_url);
    assert.match(plain.reference_signature, /^[a-f0-9]{64}$/);
    const verified = await preview.request('scan_split.preview_reference', {
      reference_image_path: source, reference_signature: plain.reference_signature,
      verify_only: true, ...grants([source]),
    });
    assert.deepEqual(verified, { ok: true, reference_signature: plain.reference_signature });
    const stale = await preview.request('scan_split.preview_reference', {
      reference_image_path: source, reference_signature: 'stale', verify_only: true, ...grants([source]),
    });
    assert.equal(stale.ok, false);
    assert.match(stale.error, /变化/);
    assert.equal(fs.existsSync(path.join(dir, 'FileToolbox/tasks.json')), false);
  } finally {
    await preview.close();
  }
  const worker = new Worker(exe, dir);
  try {
    await worker.ready;
    await assert.rejects(worker.request('ping', {}, 'invalid'), { code: -32010 });
    assert.deepEqual(await worker.request('ping'), { pong: true });
    const text = path.join(dir, '小样.txt');
    fs.writeFileSync(text, '保留原件');
    const params = {
      files: [text],
      save_method: 'copy',
      output_dir: out,
      ...grants([text], out),
      rules: [{ type: 'insert_text', text: '测试_', position: '前缀' }],
    };
    assert.equal((await worker.request('rename.preview', params))[0].new, '测试_小样.txt');
    const result = await worker.request('rename.execute', params);
    assert.equal(result.successful, 1);
    assert.equal(fs.readFileSync(result.operations[0].new_path, 'utf8'), '保留原件');
    const moved = text + '.moved';
    fs.renameSync(text, moved);
    const retry = () => worker.request('rename.undo', { undo_token: result.undo_token });
    assert.match((await retry()).failed[0].error, /原件缺失/);
    fs.writeFileSync(text, '修改内容');
    assert.match((await retry()).failed[0].error, /原件内容已更改/);
    assert.equal(fs.readFileSync(result.operations[0].new_path, 'utf8'), '保留原件');
    fs.unlinkSync(text);
    fs.renameSync(moved, text);
    // Identical bytes at the expected name do not prove this is our copy.
    // A failed undo must retain both the replacement and the retry token.
    const copy = result.operations[0].new_path;
    const savedCopy = copy + '.saved';
    fs.renameSync(copy, savedCopy);
    fs.copyFileSync(savedCopy, copy, fs.constants.COPYFILE_EXCL);
    const replaced = await retry();
    assert.equal(replaced.restored.length, 0);
    assert.equal(replaced.failed.length, 1);
    assert.deepEqual(fs.readFileSync(copy), fs.readFileSync(savedCopy));
    fs.unlinkSync(copy);
    fs.renameSync(savedCopy, copy);
    assert.equal((await retry()).restored.length, 1);
    assert.equal(fs.existsSync(copy), false);
    assert.equal(fs.readFileSync(text, 'utf8'), '保留原件');
    const stale = { ...params, ...grants([text], out) };
    fs.appendFileSync(text, '已改变');
    assert.equal((await worker.request('rename.execute', stale)).failed, 1);
    assert.deepEqual(fs.readdirSync(out), [], 'rejected source must not leave an empty copy');
    const validation = await worker.request('pdf_split.validate', { pdf_path: pdf, ...grants([pdf]) });
    assert.equal(validation.signature.length, 64);
    for (const page_ranges of ['1-2,bad,5-6', '6-2', '0,9-14', '2-6,7,8', '1-2-3', '']) {
      const invalid = await worker.request('pdf_split.preview', {
        pdf_path: pdf, config: { mode: 'by_page_range', page_ranges }, ...grants([pdf], out),
      });
      assert.equal(invalid.valid, false, page_ranges);
      assert.deepEqual(invalid.outputs, []);
    }
    const cfg = { mode: 'by_page_count', page_count: 2, output_dir: out, signatures: [validation.signature] };
    const changed = await worker.request('pdf_split.execute_async', {
      pdf_paths: [pdf], config: { ...cfg, signatures: ['0'.repeat(64)] }, ...grants([pdf], out),
    });
    const rejected = await worker.done(changed.task_id);
    assert.equal(rejected.ok, false);
    assert.equal(rejected.result.failed, 1);
    assert.deepEqual(fs.readdirSync(out), []);
    const plan = await worker.request('pdf_split.preview', {
      pdf_path: pdf,
      config: cfg,
      ...grants([pdf], out),
    });
    assert.equal(plan.outputs.length, 3);
    const split = await worker.task('pdf_split.execute_async', {
      pdf_paths: [pdf],
      config: cfg,
      ...grants([pdf], out),
    });
    assert.equal(split.output_files.length, 3);
    assert.deepEqual(split.output_files.map((p) => path.basename(p)), plan.outputs.map((p) => p.filename));
    const review = await worker.task('scan_split.scan_only', {
      pdf_path: pdf,
      options: { detection_mode: 'stamp', dpi: 96, min_segment_pages: 3 },
      ...grants([pdf]),
    });
    assert.equal(review.file_signature, validation.signature);
    assert.deepEqual(review.ocr, await worker.request('pdf_tools.ocr_status'));
    assert.equal(review.ocr.available, true);
    assert.deepEqual(review.marker_pages, [0, 2, 4]);
    assert.deepEqual(review.marker_evidence.map((r) => r.page_index), [0, 2, 4]);
    assert.equal(review.suspect_segments.length, 3);
    for (const { hits } of review.marker_evidence) {
      assert.equal(hits[0].kind, 'stamp');
      assert.equal(hits[0].bbox.length, 4);
      assert.ok(hits[0].bbox.every((n) => Number.isFinite(n) && n >= 0 && n <= 1));
    }
    assert.equal(
      review.file_signature,
      require('node:crypto').createHash('sha256').update(fs.readFileSync(pdf)).digest('hex'),
    );
    const reviewed = await worker.task('pdf_tools.run', {
      files: [pdf],
      action: 'segments',
      ...grants([pdf], out),
      options: {
        output_dir: out,
        filename: '复核导出',
        signatures: [review.file_signature],
        excluded_pages: [],
        segments: [
          [0, 1],
          [2, 3],
          [4, 5],
        ],
      },
    });
    assert.equal(reviewed.output_files.length, 3);
    const scan = await worker.task('scan_split.execute_async', {
      pdf_path: pdf,
      output_dir: out,
      options: { detection_mode: 'stamp', dpi: 96 },
      ...grants([pdf], out),
    });
    assert.deepEqual(scan.marker_pages, [0, 2, 4]);
    assert.equal(scan.output_files.length, 3);
    const ocr = await worker.task('pdf_tools.run', {
      files: [source],
      action: 'ocr',
      ...grants([source], out),
      options: { output_dir: out, filename: '离线识别', ocr_text: true, dpi: 160, language: 'chi_sim+eng' },
    });
    assert.match(fs.readFileSync(ocr.text_files[0], 'utf8').replace(/\s/g, ''), /文件工具箱.*12345678/);
    if (checkModules) verifyLoadedModules(exe, worker.child.pid);
    const inspect = await worker.task('pdf_tools.run', {
      files: ocr.output_files,
      action: 'inspect',
      options: {},
      ...grants(ocr.output_files),
    });
    assert.equal(inspect.sources[0].page_count, 1);
    const preset = await worker.request('presets.save', {
      scope: 'scan',
      name: '测试预设',
      settings: { dpi: 160 },
    });
    assert.equal((await worker.request('presets.list', { scope: 'scan' }))[0].id, preset.id);
    await worker.request('presets.delete', { scope: 'scan', id: preset.id });
    assert.equal((await worker.request('presets.list', { scope: 'scan' })).length, 0);
    const tasks = await worker.request('tasks.list');
    assert.equal(tasks.tasks.length, 6);
    assert.ok(tasks.tasks.every((t) => t.state === (t.task_id === changed.task_id ? 'failed' : 'completed')));
    assert.ok((await worker.request('history.get')).records.length >= 4);
    assert.equal(
      fs.readFileSync(path.join(dir, 'FileToolbox/history.json'), 'utf8').includes('12345678'),
      false,
    );
    await worker.request('history.clear');
    assert.equal((await worker.request('history.get')).records.length, 0);
    console.log(
      'FileKit native smoke passed. Isolated preview, grants, rename, undo, PDF, scan, OCR, tasks, presets and history.',
    );
  } finally {
    await worker.close();
    fs.rmSync(dir, { recursive: true, force: true, maxRetries: 3 });
  }
}
module.exports = { smoke };
if (require.main === module)
  smoke(path.resolve(process.argv[2] || executable)).catch((e) => {
    console.error(e);
    process.exitCode = 1;
  });
