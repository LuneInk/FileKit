'use strict';
// Real native processes and real file outputs. Never select the user's data directory.
const { Worker, fixtures, executable, grants } = require('./native_worker.cjs');
const assert = require('node:assert/strict');
const path = require('node:path');
const fs = require('node:fs');
const os = require('node:os');
const { setTimeout: delay } = require('node:timers/promises');
const { createHash } = require('node:crypto');
const digest = (file) => createHash('sha256').update(fs.readFileSync(file)).digest('hex');
const pdf = path.join(fixtures, '01-front.pdf');

async function until(check, reason) {
  for (let i = 0; i < 250; i++) {
    const result = await check();
    if (result) return result;
    await delay(40);
  }
  throw new Error('Timeout: ' + reason);
}
function repeated(n) {
  return Array.from({ length: n }, (_, i) => ({ source: 0, index: i % 3 }));
}
async function status(worker, id) {
  return (await worker.request('tasks.list')).tasks.find((t) => t.task_id === id);
}
async function pause(worker, task_id) {
  const res = await worker.request('task.pause', { task_id });
  assert.equal(res.paused, true);
  await until(async () => (await status(worker, task_id))?.state === 'paused', 'pause ' + task_id);
}
async function queue(worker) {
  const base = { files: [pdf], action: 'detect_blank', options: { pages: repeated(600) }, ...grants([pdf]) };
  const ids = ['block-one', 'block-two', 'block-three'];
  try {
    for (const task_id of ids) {
      await worker.request('pdf_tools.run', { ...base, task_id });
      await until(async () => (await status(worker, task_id))?.state === 'running', 'start ' + task_id);
      await pause(worker, task_id);
    }
    const waiting = await worker.request('pdf_tools.run', { ...base, task_id: 'blocked' });
    assert.equal(waiting.queued, true);
    await pause(worker, waiting.task_id);
    const short = await worker.request('pdf_tools.run', {
      ...base,
      task_id: 'short',
      options: { pages: repeated(1) },
    });
    assert.equal(short.queued, true);
    assert.equal((await worker.request('task.cancel', { task_id: ids[0] })).cancelled, true);
    assert.equal((await worker.done(ids[0])).cancelled, true);
    assert.equal((await worker.done('short')).ok, true);
    assert.equal((await status(worker, 'blocked')).state, 'paused');
    assert.equal((await worker.request('task.cancel', { task_id: 'blocked' })).cancelled, true);
    assert.equal((await worker.done('blocked')).cancelled, true);
    assert.equal((await worker.request('task.resume', { task_id: ids[1] })).resumed, true);
    assert.equal((await worker.request('task.cancel', { task_id: ids[1] })).cancelled, true);
    assert.equal((await worker.done(ids[1])).cancelled, true);
    assert.equal((await worker.request('task.cancel', { task_id: ids[2] })).cancelled, true);
    assert.equal((await worker.done(ids[2])).cancelled, true);
    console.log('PASS concurrent pause, resume, queued cancellation and no starvation');
  } finally {
    for (const task_id of ids) await worker.request('task.cancel', { task_id });
  }
}
async function recovery(exe, dir) {
  const output = path.join(dir, '结果');
  fs.mkdirSync(output);
  let worker = new Worker(exe, dir);
  try {
    await worker.ready;
    await queue(worker);
    const task_id = 'first';
    const options = { pages: repeated(22), output_dir: output, filename: '中断', dpi: 120 };
    await worker.request('pdf_tools.run', {
      task_id,
      action: 'export_images',
      files: [pdf],
      options,
      ...grants([pdf], output),
    });
    await until(async () => (await status(worker, task_id)).output_count >= 2, 'two published outputs');
    await pause(worker, task_id);
    const before = await status(worker, task_id);
    assert.ok(before.output_count >= 2 && before.output_count < 22);
    worker.child.kill();
    await worker.exited;
    const [intact, changed] = before.output_files;
    const original = digest(intact);
    const originalTime = fs.statSync(intact, { bigint: true }).mtimeNs;
    const bytes = fs.readFileSync(changed);
    bytes[bytes.length - 1] ^= 255;
    fs.writeFileSync(changed, bytes);
    worker = new Worker(exe, dir);
    await worker.ready;
    const interrupted = await status(worker, task_id);
    assert.equal(interrupted.state, 'interrupted');
    assert.equal(interrupted.can_retry, true);
    assert.equal(interrupted.output_count, before.output_count);
    const spec = await worker.request('tasks.retry_spec', { task_id });
    const resumed = {
      ...spec.params,
      task_id: 'retry',
      _resume_task_id: task_id,
      _input_identities: spec.input_identities,
      _output_identities: spec.output_identities,
    };
    await assert.rejects(worker.request(spec.method, { ...resumed, options: { ...options, dpi: 300 } }));
    const result = await worker.task(spec.method, resumed);
    assert.equal(result.output_files.length, 22);
    assert.equal(new Set(result.output_files).size, 22);
    assert.equal(result.output_files[0], intact);
    assert.equal(digest(intact), original);
    assert.equal(fs.statSync(intact, { bigint: true }).mtimeNs, originalTime);
    assert.deepEqual(fs.readFileSync(changed), bytes);
    assert.notEqual(result.output_files[1], changed);
    assert.equal(fs.readdirSync(output).filter((f) => f.endsWith('.png')).length, 23);
    await assert.rejects(worker.request('tasks.retry_spec', { task_id }));
    assert.equal((await status(worker, 'retry')).state, 'completed');
    assert.equal(
      (await status(worker, 'retry')).output_count,
      22,
      'journal must not count the manually modified output',
    );
    console.log(
      'PASS forced exit, original bytes and timestamps preserved, same-size tamper causes one new export',
    );
    const changedDir = path.join(dir, '替换目录');
    fs.mkdirSync(changedDir);
    const params = {
      files: [pdf],
      action: 'assemble',
      options: { output_dir: changedDir },
      ...grants([pdf], changedDir),
    };
    fs.renameSync(changedDir, changedDir + '-old');
    fs.mkdirSync(changedDir);
    await assert.rejects(worker.task('pdf_tools.run', params));
    assert.deepEqual(fs.readdirSync(changedDir), []);
    await assert.rejects(worker.task('pdf_tools.run', { ...params, ...grants([], changedDir) }));
    assert.deepEqual(fs.readdirSync(changedDir), []);
    console.log('PASS replaced directory and missing input authorization');
    // A Windows directory alias (including a short TEMP path) can have a
    // different spelling from the path of the newly written file handle.
    const actual = path.join(dir, '有空格的输出目录 Alias target');
    const alias = path.join(dir, '目录别名');
    fs.mkdirSync(actual);
    fs.symlinkSync(actual, alias, process.platform === 'win32' ? 'junction' : 'dir');
    const aliased = { ...params, options: { output_dir: alias }, ...grants([pdf], alias) };
    await worker.task('pdf_tools.run', aliased);
    assert.equal(fs.readdirSync(actual).filter((name) => name.endsWith('.pdf')).length, 1);
    fs.unlinkSync(alias);
    fs.symlinkSync(changedDir, alias, process.platform === 'win32' ? 'junction' : 'dir');
    await assert.rejects(worker.task('pdf_tools.run', aliased), /输出目录未授权或已发生变化/);
    assert.deepEqual(fs.readdirSync(changedDir), []);
    console.log('PASS authorized directory alias recorded, redirected alias rejected');
  } finally {
    await worker.close();
  }
}
async function scanRecovery(exe, dir) {
  const input = path.join(fixtures, '08-review-hints.pdf');
  const output = path.join(dir, '扫描恢复');
  fs.mkdirSync(output);
  let worker = new Worker(exe, dir);
  try {
    await worker.ready;
    const total = 72;
    const assembled = await worker.task('pdf_tools.run', {
      files: [input], action: 'assemble',
      options: {
        pages: Array.from({ length: total }, (_, i) => ({ source: 0, index: i % 6 })),
        filename: '多页合同', output_dir: output,
      },
      ...grants([input], output),
    });
    const [pdf_path] = assembled.output_files;
    const task_id = 'scan-interruption';
    await worker.request('scan_split.scan_only', {
      pdf_path, options: { detection_mode: 'auto', dpi: 150, auto_detect_feature: false,
        performance_mode: 'smart', qrcode_precheck: true, qrcode_max_attempts: 12 }, task_id, ...grants([pdf_path]),
    });
    await until(async () => (await status(worker, task_id))?.current >= 10, 'first scan checkpoint');
    await pause(worker, task_id);
    assert.ok((await status(worker, task_id)).current < total);
    worker.child.kill();
    await worker.exited;
    worker = new Worker(exe, dir);
    await worker.ready;
    const spec = await worker.request('tasks.retry_spec', { task_id });
    assert.equal(spec.method, 'scan_split.scan_only');
    const resumed = await worker.task(spec.method, {
      ...spec.params, task_id: 'resume-scan', _resume_task_id: task_id,
      _input_identities: spec.input_identities, _output_identities: spec.output_identities,
    });
    const groups = Array.from({ length: total / 6 }, (_, i) => i * 6);
    const markers = groups.flatMap(i => [i, i + 3, i + 4]);
    assert.deepEqual(resumed.marker_pages, markers);
    assert.equal(resumed.performance_stats.performance_mode, 'smart');
    assert.ok(resumed.performance_stats.pages_scanned < total);
    assert.deepEqual(resumed.marker_evidence.map((p) => p.page_index), markers);
    assert.ok(resumed.marker_evidence.every(p => p.hits[0].bbox.length === 4 &&
      p.hits[0].kind === (p.page_index % 6 === 3 ? 'qrcode' : 'stamp')));
    assert.deepEqual(resumed.suspect_pages, groups.flatMap(i => [
      { page_index: i, reason: 'stamp_frame' },
      { page_index: i + 1, reason: 'stamp_borderline' },
      { page_index: i + 2, reason: 'qr_undecoded' },
      { page_index: i + 4, reason: 'stamp_borderline' },
    ]));
    assert.ok(!JSON.stringify(resumed).includes('FILEKIT-TEST-'));
    const summary = (await status(worker, 'resume-scan')).scan_summary;
    assert.equal(summary.marker_count, markers.length);
    assert.deepEqual(summary.marker_pages, markers.slice(0, 12));
    assert.equal(fs.readdirSync(output).length, 1, 'review scan should not publish any files');
    console.log('PASS after worker termination: 72 pages, 36 correct markers, boxes and 48 review hints');
  } finally {
    await worker.close();
  }
}
const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'FileKit-Recovery-'));
const exe = path.resolve(process.argv[2] || executable);
recovery(exe, dir)
  .then(() => scanRecovery(exe, dir))
  .catch((e) => {
    console.error(e);
    process.exitCode = 1;
  })
  .finally(() => fs.rmSync(dir, { recursive: true, force: true, maxRetries: 3 }));
