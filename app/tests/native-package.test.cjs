'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const fs = require('node:fs');
const { scripts, version } = require('../package.json');
const config = require('../src-tauri/tauri.conf.json');
const { sums, vcNames, writeChanged } = require('../../scripts/setup_native_deps.cjs');

test('default launch and package commands use the native worker', () => {
  const launcher = fs.readFileSync(path.resolve(__dirname, '../../start-toolbox.cmd'), 'utf8');
  assert.match(launcher, /npm\.cmd run tauri:dev\b/);
  const checked = new Set();
  function visit(name) {
    if (checked.has(name)) return;
    checked.add(name);
    assert.ok(scripts[name], 'Missing package script ' + name);
    assert.doesNotMatch(
      scripts[name],
      /legacy:|python|\.venv|pyinstaller|\.py\b|electron-builder|electron \./i,
    );
    for (const match of scripts[name].matchAll(/npm run ([-\w:]+)/g)) visit(match[1]);
  }
  for (const name of ['dev', 'build', 'package', 'package:zip', 'package:nsis', 'package:portable'])
    visit(name);
  assert.ok(checked.has('native:prepare'));
  assert.ok(checked.has('tauri:package:zip'));
  assert.ok(checked.has('tauri:package:portable'));
  assert.ok(checked.has('tauri:package:nsis'));
  assert.equal(config.version, version);
});

test('resource manifest stages exactly the pinned assets, notices and four runtime DLLs', () => {
  const managed = Object.fromEntries(
    [...sums.keys(), 'native/NOTICE.dependencies.txt'].map((file) => [
      '../../assets/' + file,
      'assets/' + file,
    ]),
  );
  assert.equal(vcNames.length, 4);
  for (const name of vcNames) managed['../../assets/native/' + name] = name;
  assert.deepEqual(config.bundle.resources, managed);
  assert.match(config.bundle.windows.webviewInstallMode.type, /^downloadBootstrapper$/);
  assert.equal(config.bundle.externalBin?.length || 0, 0);
});

test('resource staging survives interrupted preparation and preserves existing assets on error', (t) => {
  const root = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'FileKit-asset-'));
  const target = path.join(root, 'fixture.bin');
  const abandoned = target + '.download';
  try {
    fs.writeFileSync(abandoned, 'previously interrupted');
    writeChanged(target, Buffer.from('installed'));
    assert.equal(fs.readFileSync(abandoned, 'utf8'), 'previously interrupted');
    const mock = t.mock.method(fs, 'renameSync', () => { throw new Error('in use'); });
    writeChanged(target, Buffer.from('installed'));
    assert.throws(() => writeChanged(target, Buffer.from('replacement')), /in use/);
    mock.mock.restore();
    assert.equal(fs.readFileSync(target, 'utf8'), 'installed');
    assert.deepEqual(fs.readdirSync(root).sort(), ['fixture.bin', 'fixture.bin.download']);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test('portable bundler builds verified FKPORT01 trailer and manifest', () => {
  const { buildPortableExe } = require('../../scripts/package_native.cjs');
  const { sha } = require('../../scripts/setup_native_deps.cjs');
  const root = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'FileKit-portable-test-'));
  try {
    fs.mkdirSync(path.join(root, 'assets/native'), { recursive: true });
    const exeBytes = Buffer.from('fake-app');
    const dllBytes = Buffer.from('fake-dll-contents');
    fs.writeFileSync(path.join(root, 'file-toolbox-tauri.exe'), exeBytes);
    fs.writeFileSync(path.join(root, 'assets/native/pdfium.dll'), dllBytes);
    const payload = new Map([
      ['file-toolbox-tauri.exe', sha(exeBytes)],
      ['assets/native/pdfium.dll', sha(dllBytes)],
    ]);
    const stub = Buffer.from('MZ-stub');
    const { bytes, bundleSha256 } = buildPortableExe(stub, root, payload, '2.7.1', 'file-toolbox-tauri.exe');
    assert.match(bundleSha256, /^[a-f0-9]{64}$/);
    const trailer = bytes.subarray(bytes.length - 56);
    assert.equal(trailer.toString('ascii', 0, 8), 'FKPORT01');
    const payloadOffset = Number(trailer.readBigUInt64LE(8));
    const payloadLen = Number(trailer.readBigUInt64LE(16));
    assert.equal(payloadOffset, stub.length);
    assert.equal(payloadOffset + payloadLen + 56, bytes.length);
    const manifestLen = bytes.readUInt32LE(payloadOffset);
    const manifest = JSON.parse(bytes.subarray(payloadOffset + 4, payloadOffset + 4 + manifestLen).toString('utf8'));
    assert.equal(manifest.version, '2.7.1');
    assert.equal(manifest.entry, 'file-toolbox-tauri.exe');
    assert.equal(manifest.bundle_sha256, bundleSha256);
    assert.equal(manifest.files.length, 2);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});
