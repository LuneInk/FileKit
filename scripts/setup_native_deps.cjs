'use strict';
// Fetch pinned release assets only. Build and run offline on subsequent builds.
const fs = require('node:fs');
const path = require('node:path');
const { createHash, randomUUID } = require('node:crypto');
const { execFileSync } = require('node:child_process');
const root = path.resolve(__dirname, '..');
const assets = path.join(root, 'assets');
const sums = new Map(
  fs
    .readFileSync(path.join(assets, 'runtime.sha256'), 'utf8')
    .trim()
    .split(/\r?\n/)
    .map((row) => {
      const [, sum, name] = row.match(/^([0-9a-f]{64})  ((?:native|ocr)\/[A-Za-z0-9_.-]+)$/) || [];
      if (!name) throw new Error('Malformed asset digest');
      return [name, sum];
    }),
);
const sha = (bytes) => createHash('sha256').update(bytes).digest('hex');
const verified = (name) => {
  const file = path.join(assets, name);
  return fs.existsSync(file) && sha(fs.readFileSync(file)) === sums.get(name);
};
function run(command, args) {
  return execFileSync(command, args, {
    cwd: root,
    maxBuffer: 64 * 1024 * 1024,
    windowsHide: true,
    encoding: 'utf8',
  });
}
function writeChanged(file, bytes) {
  if (fs.existsSync(file) && sha(fs.readFileSync(file)) === sha(bytes)) return;
  // A previous interrupted build must not block the next run. Keep the
  // temporary file on the destination volume for atomic replacement.
  const staging = file + '.' + randomUUID() + '.download';
  const handle = fs.openSync(staging, 'wx');
  try {
    try {
      fs.writeFileSync(handle, bytes);
    } finally {
      fs.closeSync(handle);
    }
    fs.renameSync(staging, file);
  } finally {
    fs.rmSync(staging, { force: true });
  }
}
const vcNames = ['msvcp140.dll', 'msvcp140_1.dll', 'vcruntime140.dll', 'vcruntime140_1.dll'];
function msvcRuntime() {
  const files = JSON.parse(
    run('powershell.exe', [
      '-NoProfile',
      '-NonInteractive',
      '-ExecutionPolicy',
      'Bypass',
      '-File',
      path.join(__dirname, 'find_msvc_runtime.ps1'),
    ]),
  );
  const verified = new Map();
  for (const file of files) {
    const name = path.basename(file.file).toLowerCase();
    if (!vcNames.includes(name) || verified.has(name)) throw new Error('Unexpected VC++ runtime ' + name);
    const bytes = fs.readFileSync(file.file);
    if (sha(bytes) !== file.sha256 || bytes.readUInt16LE(bytes.readUInt32LE(0x3c) + 4) !== 0x8664)
      throw new Error('Invalid x64 VC++ runtime ' + name);
    verified.set(name, { ...file, bytes });
  }
  if (verified.size !== vcNames.length) throw new Error('Incomplete x64 VC++ runtime');
  return verified;
}
function dependencies(crt) {
  const target = 'x86_64-pc-windows-msvc';
  const metadata = JSON.parse(
    run('cargo', ['metadata', '--locked', '--filter-platform', target, '--format-version', '1']),
  );
  const included = new Set(
    run('cargo', [
      'tree',
      '--locked',
      '--target',
      target,
      '-p',
      'file-toolbox-tauri',
      '-e',
      'normal',
      '--prefix',
      'none',
      '--format',
      '{p}',
    ])
      .split(/\r?\n/)
      .map((line) => line.replace(/ \(\*\)$/, '')),
  );
  const notes = [
    'FileKit | Windows x64\nThird-party notices for this build\n',
    'PDFium (chromium/8244): https://github.com/bblanchon/pdfium-binaries/releases/tag/chromium%2F8244',
    'ONNX Runtime 1.20.1: https://github.com/microsoft/onnxruntime/releases/tag/v1.20.1',
    'Microsoft Visual C++ Redistributable (x64), unmodified Microsoft binaries. Subject to Microsoft license terms.',
    'https://learn.microsoft.com/en-us/visualstudio/releases/2022/redistribution',
    ...[...crt].map(([name, entry]) => name + ' ' + entry.version + ' SHA256 ' + entry.sha256),
    'PP-OCRv4 mobile: https://www.modelscope.cn/models/RapidAI/RapidOCR/files?Revision=v3.10.0',
    'See adjacent PDFium, ONNX Runtime and OCR license and notice files.',
    'Unmodified registry sources are available from each crate URL below.\n',
  ];
  const licenses = new Map();
  function add(label, dir, license, url) {
    const names = fs
      .readdirSync(dir)
      .filter(
        (name) =>
          /^(LICEN[CS]E|COPYING|NOTICE|COPYRIGHT)(\b|_)/i.test(name) &&
          fs.statSync(path.join(dir, name)).isFile(),
      )
      .sort();
    const refs = [];
    for (const file of names) {
      const text = fs.readFileSync(path.join(dir, file), 'utf8').replace(/\r\n/g, '\n').trim();
      if (!text) continue;
      if (!licenses.has(text)) licenses.set(text, licenses.size + 1);
      refs.push(String(licenses.get(text)));
    }
    notes.push(label + ' | ' + license + ' | ' + url + (refs.length ? ' | text ' + refs.join(', ') : ''));
  }
  for (const p of metadata.packages.filter((p) => p.source && included.has(p.name + ' v' + p.version))) {
    add(
      p.name + ' ' + p.version,
      path.dirname(p.manifest_path),
      p.license || 'See source',
      'https://crates.io/crates/' + p.name + '/' + p.version,
    );
  }
  for (const name of [
    '@tauri-apps/api',
    'vue',
    '@vue/shared',
    '@vue/reactivity',
    '@vue/runtime-core',
    '@vue/runtime-dom',
    'marked',
  ]) {
    const dir = path.join(root, 'app', 'node_modules', name);
    const pkg = JSON.parse(fs.readFileSync(path.join(dir, 'package.json'), 'utf8'));
    add(
      name + ' ' + pkg.version,
      dir,
      pkg.license,
      'https://www.npmjs.com/package/' + name + '/v/' + pkg.version,
    );
  }
  for (const [text, n] of licenses) notes.push('\n===== text ' + n + ' =====\n' + text);
  writeChanged(path.join(assets, 'native/NOTICE.dependencies.txt'), notes.join('\n') + '\n');
}
function setup(force = false) {
  for (const dir of ['native', 'ocr']) fs.mkdirSync(path.join(assets, dir), { recursive: true });
  const temp = fs.mkdtempSync(path.join(assets, 'native/.fetch-'));
  function download(url, name, digest) {
    const file = path.join(temp, name);
    run('curl.exe', [
      '--fail',
      '--silent',
      '--show-error',
      '--location',
      '--proto',
      '=https',
      '--retry',
      '3',
      '--connect-timeout',
      '20',
      '--max-time',
      '300',
      '-o',
      file,
      url,
    ]);
    if (sha(fs.readFileSync(file)) !== digest) throw new Error('Download checksum mismatch: ' + name);
    return file;
  }
  function install(name, bytes) {
    if (sha(bytes) !== sums.get(name)) throw new Error('Unexpected extracted file: ' + name);
    writeChanged(path.join(assets, name), bytes);
  }
  const required = (names) => force || names.some((name) => !verified('native/' + name));
  try {
    if (required(['pdfium.dll', 'LICENSE.pdfium', 'NOTICE.pdfium.txt'])) {
      const archive = download(
        'https://github.com/bblanchon/pdfium-binaries/releases/download/chromium/8244/pdfium-win-x64.tgz',
        'pdfium.tgz',
        '10b05c6add7e0cdc5d675321b794215356c3ec48bff410c673d62a83538b798b',
      );
      run('tar.exe', ['-xf', archive, '-C', temp, 'bin/pdfium.dll', 'LICENSE', 'licenses']);
      install('native/pdfium.dll', fs.readFileSync(path.join(temp, 'bin/pdfium.dll')));
      install('native/LICENSE.pdfium', fs.readFileSync(path.join(temp, 'LICENSE')));
      const dir = path.join(temp, 'licenses');
      install(
        'native/NOTICE.pdfium.txt',
        fs
          .readdirSync(dir)
          .sort()
          .map((f) => '===== ' + f + ' =====\n' + fs.readFileSync(path.join(dir, f), 'utf8'))
          .join('\n\n'),
      );
    }
    if (required(['onnxruntime.dll', 'LICENSE.onnxruntime', 'NOTICE.onnxruntime.txt'])) {
      const prefix = 'onnxruntime-win-x64-1.20.1/';
      const archive = download(
        'https://github.com/microsoft/onnxruntime/releases/download/v1.20.1/onnxruntime-win-x64-1.20.1.zip',
        'ort.zip',
        '78d447051e48bd2e1e778bba378bec4ece11191c9e538cf7b2c4a4565e8f5581',
      );
      run('tar.exe', [
        '-xf',
        archive,
        '-C',
        temp,
        prefix + 'lib/onnxruntime.dll',
        prefix + 'LICENSE',
        prefix + 'ThirdPartyNotices.txt',
      ]);
      install('native/onnxruntime.dll', fs.readFileSync(path.join(temp, prefix, 'lib/onnxruntime.dll')));
      install('native/LICENSE.onnxruntime', fs.readFileSync(path.join(temp, prefix, 'LICENSE')));
      install(
        'native/NOTICE.onnxruntime.txt',
        fs.readFileSync(path.join(temp, prefix, 'ThirdPartyNotices.txt')),
      );
    }
    const base = 'https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/';
    for (const item of [
      'onnx/PP-OCRv4/det/ch_PP-OCRv4_det_mobile.onnx',
      'onnx/PP-OCRv4/rec/ch_PP-OCRv4_rec_mobile.onnx',
      'paddle/PP-OCRv4/rec/ch_PP-OCRv4_rec_mobile/ppocr_keys_v1.txt',
    ]) {
      const name = 'ocr/' + path.basename(item);
      if (force || !verified(name))
        install(name, fs.readFileSync(download(base + item, path.basename(item), sums.get(name))));
    }
    for (const name of sums.keys()) if (!verified(name)) throw new Error('Invalid asset: ' + name);
    const crt = msvcRuntime();
    for (const [name, entry] of crt) writeChanged(path.join(assets, 'native', name), entry.bytes);
    dependencies(crt);
    console.log(
      'Verified ' +
        sums.size +
        ' pinned assets and ' +
        crt.size +
        ' Microsoft-signed runtime DLLs. Generated third-party notices.',
    );
  } finally {
    fs.rmSync(temp, { recursive: true, force: true, maxRetries: 3 });
  }
}
module.exports = { setup, sums, verified, sha, vcNames, msvcRuntime, writeChanged };
if (require.main === module) setup(process.argv.includes('--force'));
