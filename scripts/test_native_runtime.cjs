'use strict';
// Exercise incomplete installations in a private copy. Never uninstall or change system runtimes.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { once } = require('node:events');
const { spawn, execFile } = require('node:child_process');
const { promisify } = require('node:util');
const { Worker, fixtures, grants, executable } = require('./native_worker.cjs');
const { vcNames } = require('./setup_native_deps.cjs');
const config = require('../app/src-tauri/tauri.conf.json');

async function checkDamagedOcr(exe, root, name) {
  const worker = new Worker(exe, root);
  const input = path.join(fixtures, '06-chinese-scan.pdf');
  const output = path.join(root, name + '-output');
  fs.mkdirSync(output);
  try {
    await worker.ready;
    const data = await worker.task('pdf_tools.run', {
      action: 'inspect',
      files: [input],
      options: {},
      ...grants([input]),
    });
    assert.equal(data.sources[0].page_count, 1);
    assert.equal(data.ocr.available, false);
    assert.deepEqual(await worker.request('pdf_tools.ocr_status'), data.ocr);
    assert.ok(data.ocr.message.includes(name), data.ocr.message);
    assert.match(data.ocr.message, /完整解压|重新安装/);
    await assert.rejects(
      worker.task('pdf_tools.run', {
        action: 'ocr',
        files: [input],
        options: { output_dir: output },
        ...grants([input], output),
      }),
      /完整解压|重新安装/,
    );
    assert.deepEqual(fs.readdirSync(output), []);
    const plain = await worker.task('pdf_split.execute_async', {
      pdf_paths: [input],
      config: { mode: 'by_page_count', page_count: 1, output_dir: output },
      ...grants([input], output),
    });
    assert.equal(plain.output_files.length, 1);
    assert.ok(fs.statSync(plain.output_files[0]).size > 0);
    console.log('PASS ordinary PDF split remains usable. OCR explains how to repair', name);
  } finally {
    await worker.close();
  }
}

async function checkMissingPdfium(exe, root) {
  const worker = new Worker(exe, root);
  const pdf = path.join(fixtures, '06-chinese-scan.pdf');
  const text = path.join(root, '名字.txt');
  try {
    await worker.ready;
    const { task_id } = await worker.request('pdf_tools.run', {
      action: 'inspect',
      files: [pdf],
      options: { partial_inspect: true },
      ...grants([pdf]),
    });
    const inspection = await worker.done(task_id);
    assert.equal(inspection.ok, false);
    assert.deepEqual(inspection.result.sources, []);
    assert.equal(inspection.result.errors.length, 1);
    assert.match(inspection.error, /pdfium\.dll.*(?:完整解压|重新安装)/);
    fs.writeFileSync(text, '原文', { flag: 'wx' });
    const result = await worker.request('rename.execute', {
      files: [text],
      save_method: 'copy',
      output_dir: root,
      rules: [{ type: 'insert_text', text: '新', position: '前缀' }],
      ...grants([text], root),
    });
    assert.equal(result.successful, 1);
    assert.equal(fs.readFileSync(path.join(root, '新名字.txt'), 'utf8'), '原文');
    await worker.request('rename.undo', { undo_token: result.undo_token });
    assert.ok(!fs.existsSync(path.join(root, '新名字.txt')));
    assert.equal(fs.readFileSync(text, 'utf8'), '原文');
    console.log('PASS missing PDFium blocks PDF import with a repair hint, text rename and undo still work');
  } finally {
    await worker.close();
  }
}

async function checkRestored(exe, root) {
  const worker = new Worker(exe, root);
  const source = path.join(fixtures, '06-chinese-scan.pdf');
  const out = path.join(root, 'repaired');
  fs.mkdirSync(out);
  try {
    await worker.ready;
    const result = await worker.task('pdf_tools.run', {
      files: [source],
      action: 'ocr',
      ...grants([source], out),
      options: { output_dir: out, filename: '恢复测试', ocr_text: true, dpi: 160, language: 'chi_sim+eng' },
    });
    assert.match(fs.readFileSync(result.text_files[0], 'utf8').replace(/\s/g, ''), /文件工具箱.*12345678/);
    assert.ok(fs.statSync(result.output_files[0]).size > 0);
    console.log('PASS restoring the original files and restarting recovers Chinese OCR and PDF export');
  } finally {
    await worker.close();
  }
}

async function checkWebView(exe, root) {
  const empty = path.join(root, 'empty-webview');
  fs.mkdirSync(empty);
  const child = spawn(exe, [], {
    cwd: root,
    windowsHide: true,
    env: {
      ...process.env,
      APPDATA: root,
      LOCALAPPDATA: root,
      WEBVIEW2_BROWSER_EXECUTABLE_FOLDER: empty,
      WEBVIEW2_USER_DATA_FOLDER: path.join(root, 'browser'),
    },
  });
  const exited = once(child, 'close');
  const interactive = process.env.FILEKIT_INTERACTIVE === '1';
  const timeout = setTimeout(() => child.kill(), interactive ? 120000 : 17000);
  try {
    if (interactive) {
      console.log('DISMISS FileKit WebView2 repair prompt with No');
      assert.equal((await exited)[0], 0);
      console.log('PASS native WebView2 repair prompt dismissed by tester');
      return;
    }
    // Inspect only the window belonging to our own process. Select No, never open the download page.
    await promisify(execFile)(
      'powershell.exe',
      [
        '-NoProfile',
        '-NonInteractive',
        '-Command',
        "$ErrorActionPreference='Stop'; [Console]::OutputEncoding=[Text.UTF8Encoding]::new($false); " +
          "Add-Type -Name RepairDialog -Namespace FileKitTest -MemberDefinition '" +
          '[System.Runtime.InteropServices.DllImport("user32.dll")] public static extern System.IntPtr GetDlgItem(System.IntPtr window,int id); ' +
          '[System.Runtime.InteropServices.DllImport("user32.dll")] public static extern bool PostMessageW(System.IntPtr window,uint msg,System.IntPtr wParam,System.IntPtr lParam);\'; ' +
          'for ($i=0; $i -lt 60; $i++){ $p=Get-Process -Id ' +
          child.pid +
          '; ' +
          "if ($p.ProcessName -ne 'file-toolbox-tauri') {throw 'Unexpected process'}; " +
          "if ($p.MainWindowTitle -eq 'FileKit 需要 WebView2') { " +
          '$no=[FileKitTest.RepairDialog]::GetDlgItem($p.MainWindowHandle,7); ' +
          'if ($no -ne [IntPtr]::Zero -and [FileKitTest.RepairDialog]::PostMessageW($no,0xf5,[IntPtr]::Zero,[IntPtr]::Zero)){ exit 0 } }; ' +
          "Start-Sleep -Milliseconds 150 }; throw 'FileKit WebView2 repair prompt was not shown'",
      ],
      { windowsHide: true, timeout: 15000 },
    );
    assert.equal((await exited)[0], 0);
    console.log('PASS WebView2 unavailable, native repair prompt dismissed without opening a browser');
  } finally {
    clearTimeout(timeout);
    if (child.exitCode === null) child.kill();
    await exited;
  }
}

async function checkWorkbench(exe) {
  const { run } = require('../app/tests/native-window.cjs');
  await run(async ({ page, choose, source, out, snap }) => {
    const button = (name) => page.getByRole('button', { name });
    await choose(button('添加 PDF / 图片'), path.join(source, '06-chinese-scan.pdf'));
    await page
      .getByText(/共 1 页/)
      .first()
      .waitFor();
    await button(/^离线 OCR/).click();
    const warning = page.getByText(/离线 OCR 暂不可用.*msvcp140_1\.dll/).first();
    await warning.scrollIntoViewIfNeeded();
    assert.ok(await warning.isVisible());
    assert.ok(await button(/导出 PDF · 1 页/).isDisabled());
    await snap('11-ocr-unavailable');
    await button(/^整理.*合并/).click();
    assert.ok(await button(/导出 PDF · 1 页/).isEnabled());
    await choose(button(/导出 PDF · 1 页/), out);
    await page.getByText('处理完成', { exact: true }).first().waitFor();
    assert.ok(fs.existsSync(path.join(out, '整理结果.pdf')));
    console.log('PASS WebView2 explains missing library and allows ordinary PDF export');
  }, exe);
}

async function test(original) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'FileKit-Runtime-'));
  try {
    const exe = path.join(root, path.basename(original));
    fs.copyFileSync(original, exe);
    const crt = 'msvcp140_1.dll';
    const model = 'ch_PP-OCRv4_det_mobile.onnx';
    assert.ok(vcNames.includes(crt));
    const copy = (relative) => {
      const target = path.join(root, relative);
      fs.mkdirSync(path.dirname(target), { recursive: true });
      fs.copyFileSync(path.join(path.dirname(original), relative), target, fs.constants.COPYFILE_EXCL);
    };
    for (const target of Object.values(config.bundle.resources)) copy(target);
    // Each case gets a fresh worker so the previous process cannot mask missing libraries.
    for (const relative of [...vcNames, 'assets/native/onnxruntime.dll', 'assets/native/pdfium.dll']) {
      const file = path.join(root, relative);
      fs.renameSync(file, file + '.absent');
      if (relative.endsWith('/pdfium.dll')) await checkMissingPdfium(exe, root);
      else await checkDamagedOcr(exe, root, path.basename(relative));
      if (relative === crt && !process.argv.includes('--worker-only')) await checkWorkbench(exe);
      fs.renameSync(file + '.absent', file);
    }
    const modelPath = path.join(root, 'assets/ocr', model);
    fs.renameSync(modelPath, modelPath + '.original');
    fs.writeFileSync(modelPath, 'corrupt test model', { flag: 'wx' });
    await checkDamagedOcr(exe, root, model);
    fs.renameSync(modelPath + '.original', modelPath);
    await checkRestored(exe, root);
    if (!process.argv.includes('--worker-only')) await checkWebView(exe, root);
  } finally {
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 250 });
  }
}
test(path.resolve(process.argv.slice(2).find((arg) => !arg.startsWith('--')) || executable)).catch((e) => {
  console.error(e);
  process.exitCode = 1;
});
