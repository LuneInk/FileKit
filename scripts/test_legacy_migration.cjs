'use strict';
// Verify end-to-end legacy Electron 2.7.1 data migration against the live native worker
// in an isolated APPDATA directory (never touches real user data).
const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { Worker, identity, grants, executable, fixtures } = require('./native_worker.cjs');

function sha256File(file) {
  const bytes = fs.readFileSync(file);
  return { size: bytes.length, sha256: createHash('sha256').update(bytes).digest('hex') };
}

async function run(exe = executable) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'FileKit-legacy271-'));
  const appData = path.join(root, 'FileToolbox');
  const docs = path.join(root, 'docs');
  const splitOut = path.join(root, 'split-out');
  const scanOut = path.join(root, 'scan-out');
  fs.mkdirSync(appData, { recursive: true });
  fs.mkdirSync(docs, { recursive: true });
  fs.mkdirSync(splitOut, { recursive: true });
  fs.mkdirSync(scanOut, { recursive: true });

  const pdf = path.join(docs, '03-scan-markers.pdf');
  fs.copyFileSync(path.join(fixtures, '03-scan-markers.pdf'), pdf);
  const pdfSig = sha256File(pdf).sha256;
  const pdfId = identity(pdf);
  const splitOutId = identity(splitOut);
  const scanOutId = identity(scanOut);

  // Pre-seed completed legacy 2.7.1 unit outputs to prove v1 checkpoint reuse leaves them untouched.
  const legacySplitPart1 = path.join(splitOut, '03-scan-markers_part1.pdf');
  const legacyScanPart1 = path.join(scanOut, '旧扫描_001.pdf');
  fs.writeFileSync(legacySplitPart1, fs.readFileSync(pdf));
  fs.writeFileSync(legacyScanPart1, fs.readFileSync(pdf));
  const oldMtime = new Date('2025-01-01T00:00:00Z');
  fs.utimesSync(legacySplitPart1, oldMtime, oldMtime);
  fs.utimesSync(legacyScanPart1, oldMtime, oldMtime);
  const splitPart1StatBefore = fs.statSync(legacySplitPart1, { bigint: true }).mtimeNs;
  const scanPart1StatBefore = fs.statSync(legacyScanPart1, { bigint: true }).mtimeNs;
  const splitPart1Hash = sha256File(legacySplitPart1);
  const scanPart1Hash = sha256File(legacyScanPart1);

  fs.writeFileSync(
    path.join(appData, 'history.json'),
    JSON.stringify([
      {
        id: '50d9feea',
        operation_type: 'pdf_split',
        timestamp: '2026-12-30T10:47:10.497790',
        description: '旧版测试',
        details: { count: 3 },
        session_id: '93877d47',
        success: true,
        error_message: null,
        level: 'success',
        source: 'pdf_split',
        message: '旧版测试',
      },
    ]),
  );

  fs.writeFileSync(
    path.join(appData, 'presets.json'),
    JSON.stringify({
      version: 1,
      presets: [
        { id: '11b845a6a92745918476d3c338456858', scope: 'scan', name: '旧扫描', settings: { dpi: 168 } },
        { id: '54b87b75967640759cab6d65e105f712', scope: 'workbench', name: '旧工作台', settings: { prefix: '测试' } },
      ],
    }),
  );

  const splitParams = {
    pdf_paths: [pdf],
    config: { mode: 'by_page_count', page_count: 2, output_dir: splitOut, signatures: [pdfSig] },
  };
  const scanParams = {
    pdf_path: pdf,
    output_dir: scanOut,
    prefix: '旧扫描',
    options: { detection_mode: 'stamp', dpi: 96 },
  };

  fs.writeFileSync(
    path.join(appData, 'tasks.json'),
    JSON.stringify({
      version: 1,
      sequence: 5,
      tasks: [
        {
          task_id: 'legacy_split_v1',
          method: 'pdf_split.execute_async',
          state: 'running',
          phase: 'splitting',
          current: 1,
          total: 3,
          file: pdf,
          error: '',
          params: splitParams,
          input_identities: { [pdf]: pdfId },
          output_identities: { [splitOutId.canonical]: splitOutId },
          output_files: [legacySplitPart1],
          checkpoint: {
            version: 1,
            operation: 'pdf_split',
            units: {
              '0:0': {
                complete: true,
                pages: [0, 1],
                files: { pdf: { path: legacySplitPart1, size: splitPart1Hash.size, sha256: splitPart1Hash.sha256 } },
              },
            },
          },
          created_at: '2026-12-30T02:47:10.538+00:00',
          updated_at: '2026-12-30T02:47:11.000+00:00',
        },
        {
          task_id: 'legacy_scan_v1',
          method: 'scan_split.execute_async',
          state: 'running',
          phase: 'writing',
          current: 1,
          total: 3,
          file: pdf,
          error: '',
          params: scanParams,
          input_identities: { [pdf]: pdfId },
          output_identities: { [scanOutId.canonical]: scanOutId },
          output_files: [legacyScanPart1],
          checkpoint: {
            version: 1,
            operation: 'scan_execute',
            scan: { total_pages: 6, markers: [0, 2, 4] },
            units: {
              '0': {
                complete: true,
                pages: [0, 1],
                files: { pdf: { path: legacyScanPart1, size: scanPart1Hash.size, sha256: scanPart1Hash.sha256 } },
              },
            },
          },
          created_at: '2026-12-30T02:48:10.538+00:00',
          updated_at: '2026-12-30T02:48:11.000+00:00',
        },
      ],
    }),
  );

  const worker = new Worker(exe, root);
  try {
    await worker.ready;

    // 1. Legacy history & presets load intact.
    const hist = await worker.request('history.get', { count: 100, current_session: false });
    assert.equal(hist.storage_error, null);
    assert.equal(hist.records.length, 1);
    assert.equal(hist.records[0].description, '旧版测试');
    assert.equal((await worker.request('presets.list', { scope: 'scan' }))[0].name, '旧扫描');
    assert.equal((await worker.request('presets.list', { scope: 'workbench' }))[0].name, '旧工作台');

    // 2. Running legacy tasks become interrupted & retryable.
    const listed = await worker.request('tasks.list');
    assert.equal(listed.storage_error, undefined);
    const byId = new Map(listed.tasks.map((t) => [t.task_id, t]));
    assert.equal(byId.get('legacy_split_v1').state, 'interrupted');
    assert.equal(byId.get('legacy_split_v1').can_retry, true);
    assert.equal(byId.get('legacy_scan_v1').state, 'interrupted');
    assert.equal(byId.get('legacy_scan_v1').can_retry, true);

    // 3. Resuming legacy v1 pdf_split reuses part 1 untouched and finishes parts 2 & 3.
    const splitResumed = await worker.task('pdf_split.execute_async', {
      ...splitParams,
      _resume_task_id: 'legacy_split_v1',
      ...grants([pdf], splitOut),
    });
    assert.equal(splitResumed.output_files.length, 3);
    assert.equal(fs.realpathSync.native(splitResumed.output_files[0]), fs.realpathSync.native(legacySplitPart1));
    assert.equal(fs.readdirSync(splitOut).length, 3, 'Split retry must not duplicate an old output');
    assert.equal(fs.statSync(legacySplitPart1, { bigint: true }).mtimeNs, splitPart1StatBefore, 'Legacy split part1 should be reused untouched');

    // 4. Resuming legacy v1 scan_split reuses legacy scan markers + part 1 untouched and writes parts 2 & 3.
    const scanResumed = await worker.task('scan_split.execute_async', {
      ...scanParams,
      _resume_task_id: 'legacy_scan_v1',
      ...grants([pdf], scanOut),
    });
    assert.deepEqual(scanResumed.marker_pages, [0, 2, 4]);
    assert.equal(scanResumed.output_files.length, 3);
    assert.equal(fs.realpathSync.native(scanResumed.output_files[0]), fs.realpathSync.native(legacyScanPart1));
    assert.equal(fs.readdirSync(scanOut).length, 3, 'Scan retry must not duplicate an old output');
    assert.equal(fs.statSync(legacyScanPart1, { bigint: true }).mtimeNs, scanPart1StatBefore, 'Legacy scan part1 should be reused untouched');

    console.log('PASS legacy 2.7.1 migration: history, presets, v1 pdf_split & scan_split checkpoint resume verified.');
  } finally {
    await worker.close();
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
  }
}

module.exports = { run };
if (require.main === module) {
  run(path.resolve(process.argv[2] || executable)).catch((err) => {
    console.error(err);
    process.exitCode = 1;
  });
}
