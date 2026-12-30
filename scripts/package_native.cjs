'use strict';
// Package only files in the verified Tauri resource map. Never glob target/release.
const fs = require('node:fs');
const path = require('node:path');
const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const { execFileSync } = require('node:child_process');
const zlib = require('node:zlib');
const { Worker, root, executable } = require('./native_worker.cjs');
const { smoke } = require('./smoke_native.cjs');
const { sums, sha, msvcRuntime } = require('./setup_native_deps.cjs');
const config = require('../app/src-tauri/tauri.conf.json');
const release = path.dirname(executable);
const name = path.basename(executable);
const stem = 'FileKit-' + config.version + '-Tauri-x64';

function checkX64(bytes) {
  assert.equal(bytes.toString('ascii', 0, 2), 'MZ', 'Missing PE header');
  const offset = bytes.readUInt32LE(0x3c);
  assert.equal(bytes.readUInt32LE(offset), 0x4550);
  assert.equal(bytes.readUInt16LE(offset + 4), 0x8664, 'Expected Windows x64');
}
function importedDlls(bytes) {
  checkX64(bytes);
  const pe = bytes.readUInt32LE(0x3c);
  const numSections = bytes.readUInt16LE(pe + 6);
  const optSize = bytes.readUInt16LE(pe + 20);
  const optOffset = pe + 24;
  assert.equal(bytes.readUInt16LE(optOffset), 0x20b, 'Expected PE32+');
  const importRva = bytes.readUInt32LE(optOffset + 120);
  if (!importRva) return [];
  const sections = [];
  const secStart = optOffset + optSize;
  for (let i = 0; i < numSections; i++) {
    const s = secStart + i * 40;
    sections.push({
      vsize: bytes.readUInt32LE(s + 8),
      vaddr: bytes.readUInt32LE(s + 12),
      rsize: bytes.readUInt32LE(s + 16),
      rptr: bytes.readUInt32LE(s + 20),
    });
  }
  const rvaToOffset = (rva) => {
    for (const sec of sections) {
      const span = Math.max(sec.vsize, sec.rsize);
      if (rva >= sec.vaddr && rva < sec.vaddr + span) return sec.rptr + (rva - sec.vaddr);
    }
    throw new Error('Unmapped PE RVA 0x' + rva.toString(16));
  };
  const dlls = [];
  let desc = rvaToOffset(importRva);
  while (desc + 20 <= bytes.length) {
    const ilt = bytes.readUInt32LE(desc);
    const nameRva = bytes.readUInt32LE(desc + 12);
    const iat = bytes.readUInt32LE(desc + 16);
    if (!ilt && !nameRva && !iat) break;
    const nameStart = rvaToOffset(nameRva);
    const nameEnd = bytes.indexOf(0, nameStart);
    dlls.push(bytes.toString('ascii', nameStart, nameEnd));
    desc += 20;
  }
  return dlls;
}
function buildPortableLauncher() {
  const targetDir = path.join(root, 'target', 'portable-launcher');
  const env = { ...process.env };
  const existing = (env.RUSTFLAGS || '').trim();
  env.RUSTFLAGS = existing.includes('+crt-static')
    ? existing
    : (existing ? existing + ' ' : '') + '-C target-feature=+crt-static';
  execFileSync(
    'cargo',
    [
      'build',
      '--release',
      '--manifest-path',
      path.join(root, 'Cargo.toml'),
      '--package',
      'filekit-portable',
      '--target-dir',
      targetDir,
    ],
    { cwd: root, env, windowsHide: true, stdio: 'inherit' },
  );
  const launcherPath = path.join(targetDir, 'release', 'filekit-portable.exe');
  const launcherBytes = fs.readFileSync(launcherPath);
  const dlls = importedDlls(launcherBytes).map((d) => d.toLowerCase());
  for (const forbidden of ['vcruntime140.dll', 'vcruntime140_1.dll', 'msvcp140.dll', 'msvcp140_1.dll']) {
    assert.ok(
      !dlls.includes(forbidden),
      'Portable launcher must not depend on external CRT DLL: ' + forbidden + ' (imports: ' + dlls.join(', ') + ')',
    );
  }
  return launcherBytes;
}
function buildPortableExe(launcherBytes, releaseDir, payload, version, entryName) {
  const entries = [];
  const chunks = [];
  const sorted = [...payload.entries()].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
  for (const [relPath, expectedSum] of sorted) {
    const raw = fs.readFileSync(path.join(releaseDir, relPath));
    assert.equal(sha(raw), expectedSum, 'Payload hash drift for ' + relPath);
    const compressed = zlib.deflateRawSync(raw, { level: 9 });
    entries.push({
      path: relPath,
      raw_size: raw.length,
      compressed_size: compressed.length,
      sha256: expectedSum,
    });
    chunks.push(compressed);
  }
  const bundleHasher = createHash('sha256');
  bundleHasher.update(version + '\0' + entryName + '\n', 'utf8');
  for (const entry of entries) {
    bundleHasher.update(entry.path + '\0' + String(entry.raw_size) + '\0' + entry.sha256.toLowerCase() + '\n', 'utf8');
  }
  const bundleSha256 = bundleHasher.digest('hex');
  const manifestBuf = Buffer.from(
    JSON.stringify({
      version,
      entry: entryName,
      bundle_sha256: bundleSha256,
      files: entries,
    }),
    'utf8',
  );
  const manifestLenBuf = Buffer.alloc(4);
  manifestLenBuf.writeUInt32LE(manifestBuf.length, 0);
  const manifestHash = createHash('sha256').update(manifestBuf).digest();

  const payloadOffset = BigInt(launcherBytes.length);
  const dataLen = chunks.reduce((sum, chunk) => sum + chunk.length, 0);
  const payloadLen = BigInt(4 + manifestBuf.length + dataLen);
  const trailer = Buffer.alloc(56);
  trailer.write('FKPORT01', 0, 8, 'ascii');
  trailer.writeBigUInt64LE(payloadOffset, 8);
  trailer.writeBigUInt64LE(payloadLen, 16);
  manifestHash.copy(trailer, 24);

  return {
    bytes: Buffer.concat([launcherBytes, manifestLenBuf, manifestBuf, ...chunks, trailer]),
    bundleSha256,
  };
}
function expectedPayload(kind = 'zip') {
  const version = require('../app/package.json').version;
  assert.match(version, /^\d+\.\d+\.\d+$/);
  assert.equal(config.version, version);
  const manifest = fs.readFileSync(path.join(root, 'Cargo.toml'), 'utf8');
  assert.equal(manifest.match(/^version\s*=\s*"([^"]+)"/m)?.[1], version);
  const payload = new Map();
  const exe = fs.readFileSync(executable);
  checkX64(exe);
  if (kind === 'nsis') {
    // Tauri writes this three-byte installer marker during bundling and
    // restores the unbundled executable afterwards. Match all other bytes.
    const marker = '__TAURI_BUNDLE_TYPE_VAR_UNK';
    const offset = exe.indexOf(marker);
    assert.ok(offset >= 0 && offset === exe.lastIndexOf(marker), 'Unexpected Tauri executable marker');
    exe.write('NSS', offset + marker.length - 3, 3, 'ascii');
  }
  payload.set(name, sha(exe));
  const assets = new Set([...sums.keys(), 'native/NOTICE.dependencies.txt']);
  const crt = msvcRuntime();
  for (const [source, target] of Object.entries(config.bundle.resources)) {
    if (crt.has(target)) {
      assert.equal(source, '../../assets/native/' + target);
      const bytes = fs.readFileSync(path.join(release, target));
      checkX64(bytes);
      assert.equal(sha(bytes), crt.get(target).sha256, 'Wrong VC++ runtime ' + target);
      payload.set(target, sha(bytes));
      crt.delete(target);
      continue;
    }
    assert.equal(source, '../../' + target);
    assert.ok(target.startsWith('assets/') && assets.delete(target.slice(7)), 'Unexpected asset ' + target);
    const bytes = fs.readFileSync(path.join(release, target));
    const sum = sha(bytes);
    assert.equal(sum, sha(fs.readFileSync(path.join(root, target))), 'Stale resource ' + target);
    if (sums.has(target.slice(7))) assert.equal(sum, sums.get(target.slice(7)), 'Hash mismatch ' + target);
    if (target.endsWith('.dll')) checkX64(bytes);
    payload.set(target, sum);
  }
  assert.equal(assets.size, 0, 'Missing assets ' + [...assets].join(', '));
  assert.equal(crt.size, 0, 'Missing VC++ runtime ' + [...crt.keys()].join(', '));
  return payload;
}
function files(dir, base = dir) {
  return fs.readdirSync(dir, { withFileTypes: true }).flatMap((ent) => {
    assert.ok(!ent.isSymbolicLink());
    const file = path.join(dir, ent.name);
    return ent.isDirectory() ? files(file, base) : [path.relative(base, file).replaceAll('\\', '/')];
  });
}
async function verifyPayload(dir, payload, ignore = []) {
  const skip = new Set(ignore);
  assert.deepEqual(
    files(dir).filter((f) => !skip.has(f)).sort(),
    [...payload.keys()].sort(),
  );
  for (const [file, sum] of payload) {
    assert.equal(sha(fs.readFileSync(path.join(dir, file))), sum, 'Contents differ: ' + file);
  }
  await smoke(path.join(dir, name), true);
}
async function pingWorker(exe, folder) {
  const worker = new Worker(exe, folder);
  try {
    await worker.ready;
    assert.deepEqual(await worker.request('ping'), { pong: true });
  } finally {
    await worker.close();
  }
}
async function verifyPortableExe(archive, temp, payload, bundleSha256) {
  const customRoot = path.join(temp, 'portable-cache');
  const cacheBase = path.join(customRoot, 'filekit-portable-cache');
  // Unrelated folders both in the custom root and inside the isolated cache dir must be preserved.
  const unrelatedCustom = path.join(customRoot, 'review-only', 'unrelated.txt');
  const unrelatedInside = path.join(cacheBase, 'review-only', 'unrelated.txt');
  const unownedVersioned = path.join(cacheBase, '2.7.0-000000000000', name);
  const staleStagingDir = path.join(cacheBase, '.filekit-staging-43210-1234567800000000000');
  const staleStagingUnlisted = path.join(staleStagingDir, 'handoff-review.txt');
  fs.mkdirSync(path.dirname(unrelatedCustom), { recursive: true });
  fs.mkdirSync(path.dirname(unrelatedInside), { recursive: true });
  fs.mkdirSync(path.dirname(unownedVersioned), { recursive: true });
  fs.mkdirSync(staleStagingDir, { recursive: true });
  fs.writeFileSync(unrelatedCustom, 'keep-custom-root');
  fs.writeFileSync(unrelatedInside, 'keep-inside-cache');
  fs.writeFileSync(unownedVersioned, 'no-owner-marker');
  fs.writeFileSync(path.join(staleStagingDir, '.filekit-staging.marker'), 'com.filetoolbox.filekit.portable\n');
  fs.writeFileSync(staleStagingUnlisted, 'keep-unlisted-in-staging');
  const staleTime = new Date(Date.now() - 300000);
  fs.utimesSync(staleStagingDir, staleTime, staleTime);

  // Create one genuinely owned old cache (valid .filekit-portable-runtime.json) that SHOULD be pruned.
  const oldExeBytes = Buffer.from('stale-owned-exe-payload');
  const oldExeSha = sha(oldExeBytes);
  const oldBundleSha = createHash('sha256')
    .update('2.7.0\0' + name + '\n' + name + '\0' + String(oldExeBytes.length) + '\0' + oldExeSha + '\n', 'utf8')
    .digest('hex');
  const oldDirName = '2.7.0-' + oldBundleSha.slice(0, 12);
  const ownedOldDir = path.join(cacheBase, oldDirName);
  fs.mkdirSync(ownedOldDir, { recursive: true });
  fs.writeFileSync(path.join(ownedOldDir, name), oldExeBytes);
  fs.writeFileSync(
    path.join(ownedOldDir, '.filekit-portable-runtime.json'),
    JSON.stringify({
      app_id: 'com.filetoolbox.filekit.portable',
      schema_version: 1,
      version: '2.7.0',
      entry: name,
      bundle_sha256: oldBundleSha,
      dir_name: oldDirName,
      files: [{ path: name, raw_size: oldExeBytes.length, compressed_size: 0, sha256: oldExeSha }],
    }),
  );

  const runtimeDir = path.join(cacheBase, config.version + '-' + bundleSha256.slice(0, 12));
  const workDir = path.join(temp, 'portable-run');
  fs.mkdirSync(workDir, { recursive: true });

  const prevCacheEnv = process.env.FILEKIT_PORTABLE_CACHE_DIR;
  process.env.FILEKIT_PORTABLE_CACHE_DIR = customRoot;
  try {
    // 1. Cold start extracts into isolated cache subdir, prunes ONLY verified owned old cache,
    //    and preserves unrelated/unowned folders.
    await pingWorker(archive, workDir);
    assert.equal(fs.existsSync(ownedOldDir), false, 'Verified owned stale runtime dir should be pruned');
    assert.equal(fs.existsSync(unrelatedCustom), true, 'Unrelated folder in custom root must be preserved');
    assert.equal(fs.existsSync(unrelatedInside), true, 'Unrelated folder in cache base must be preserved');
    assert.equal(fs.existsSync(unownedVersioned), true, 'Unowned folder without marker must be preserved');
    assert.equal(fs.existsSync(staleStagingUnlisted), true, 'Unlisted file in stale staging dir must be preserved');
    assert.equal(fs.readFileSync(staleStagingUnlisted, 'utf8'), 'keep-unlisted-in-staging');
    const owner = JSON.parse(fs.readFileSync(path.join(runtimeDir, '.filekit-portable-runtime.json'), 'utf8'));
    assert.equal(owner.app_id, 'com.filetoolbox.filekit.portable');
    assert.equal(owner.bundle_sha256, bundleSha256);
    await verifyPayload(runtimeDir, payload, ['.filekit-portable-runtime.json']);

    // 2. Adding a benign extra file inside the current runtime dir + corrupting pdfium.dll
    //    self-heals pdfium.dll in place while preserving the extra file.
    const extraUserFile = path.join(runtimeDir, 'user-note.txt');
    fs.writeFileSync(extraUserFile, 'keep-extra-file');
    const pdfiumPath = path.join(runtimeDir, 'assets/native/pdfium.dll');
    const tampered = fs.readFileSync(pdfiumPath);
    tampered[64] ^= 0xff;
    fs.writeFileSync(pdfiumPath, tampered);
    await pingWorker(archive, workDir);
    assert.equal(sha(fs.readFileSync(pdfiumPath)), payload.get('assets/native/pdfium.dll'), 'Self-heal failed');
    assert.equal(fs.readFileSync(extraUserFile, 'utf8'), 'keep-extra-file', 'Self-heal must preserve extra non-program file');

    // 3. Full native smoke runs cleanly through the single-file portable executable.
    await smoke(archive, false);
  } finally {
    if (prevCacheEnv === undefined) delete process.env.FILEKIT_PORTABLE_CACHE_DIR;
    else process.env.FILEKIT_PORTABLE_CACHE_DIR = prevCacheEnv;
  }
}
function run(exe, args, cwd) {
  return execFileSync(exe, args, { cwd, windowsHide: true, encoding: 'utf8', maxBuffer: 16 * 1024 * 1024 });
}
function copyFiles(from, to, names) {
  for (const file of names) {
    fs.mkdirSync(path.dirname(path.join(to, file)), { recursive: true });
    fs.copyFileSync(path.join(from, file), path.join(to, file), fs.constants.COPYFILE_EXCL);
  }
}
// This reader runs only in the packager. It neither executes the installer
// nor mounts the host filesystem, and only writes verified, expected files.
async function extractNsis(archive, unpack, payload) {
  const seven = require(require.resolve('7z-wasm', { paths: [path.join(root, 'app')] }));
  const bytes = fs.readFileSync(archive);
  async function read(args) {
    const log = [];
    const print = (line) => log.push(line);
    const zip = await seven({ print, printErr: print });
    zip.FS.writeFile('package.exe', bytes);
    const code = zip.callMain(args);
    assert.equal(code, 0, log.slice(-10).join('\n'));
    return { fs: zip.FS, log };
  }
  const { log } = await read(['l', '-slt', 'package.exe']);
  const names = log.filter((line) => line.startsWith('Path = '))
    .map((line) => line.slice(7).replaceAll('\\', '/'))
    .filter((name) => name !== 'package.exe' && !name.startsWith('$PLUGINSDIR/'));
  assert.deepEqual(names.sort(), [...payload.keys()].sort(), 'Unexpected NSIS payload');
  const files = await read(['x', '-y', '-bsp0', '-oapp', 'package.exe', ...payload.keys()]);
  for (const [file, hash] of payload) {
    const data = files.fs.readFile('app/' + file);
    assert.equal(sha(data), hash, 'Corrupt NSIS entry ' + file);
    const target = path.join(unpack, file);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, data, { flag: 'wx' });
  }
}
async function pack(kind) {
  if (!['zip', 'nsis', 'portable'].includes(kind)) throw new Error('Use zip, nsis, or portable');
  const payload = expectedPayload(kind);
  const dest = path.join(root, 'dist', ...(kind === 'nsis' ? ['tauri-nsis'] : []));
  fs.mkdirSync(dest, { recursive: true });
  const temp = fs.mkdtempSync(path.join(dest, '.verify-'));
  const unpack = path.join(temp, 'extracted');
  fs.mkdirSync(unpack);
  try {
    const out = stem + (kind === 'zip' ? '.zip' : kind === 'portable' ? '-portable.exe' : '-setup.exe');
    const archive = path.join(temp, out);
    if (kind === 'zip') {
      copyFiles(release, path.join(temp, stem), payload.keys());
      run('tar.exe', ['-a', '-cf', out, stem], temp);
      run('tar.exe', ['-xf', archive, '-C', unpack], temp);
      assert.deepEqual(fs.readdirSync(unpack), [stem]);
      await verifyPayload(path.join(unpack, stem), payload);
    } else if (kind === 'portable') {
      const launcherBytes = buildPortableLauncher();
      const { bytes: portableBytes, bundleSha256 } = buildPortableExe(
        launcherBytes,
        release,
        payload,
        config.version,
        name,
      );
      fs.writeFileSync(archive, portableBytes);
      await verifyPortableExe(archive, temp, payload, bundleSha256);
    } else {
      const setup = path.join(
        release,
        'bundle/nsis',
        config.productName + '_' + config.version + '_x64-setup.exe',
      );
      fs.copyFileSync(setup, archive);
      await extractNsis(archive, unpack, payload);
      await verifyPayload(unpack, payload);
    }
    const bytes = fs.readFileSync(archive);
    fs.writeFileSync(archive + '.sha256', sha(bytes) + '  ' + out + '\n', 'ascii');
    if (kind === 'nsis') {
      const digest = createHash('sha512').update(bytes).digest('hex');
      fs.writeFileSync(
        path.join(temp, 'latest-tauri.yml'),
        'version: ' +
          config.version +
          '\npath: ' +
          out +
          '\nsize: ' +
          bytes.length +
          '\nsha512: ' +
          digest +
          '\n',
      );
    }
    for (const file of [out, out + '.sha256', ...(kind === 'nsis' ? ['latest-tauri.yml'] : [])])
      fs.renameSync(path.join(temp, file), path.join(dest, file));
    console.log(
      JSON.stringify({
        artifact: path.join(dest, out),
        bytes: bytes.length,
        sha256: sha(bytes),
        verified: payload.size,
      }),
    );
  } finally {
    fs.rmSync(temp, { force: true, recursive: true, maxRetries: 5 });
  }
}
module.exports = { expectedPayload, checkX64, importedDlls, buildPortableExe, verifyPayload };
if (require.main === module)
  pack(process.argv[2]).catch((error) => {
    console.error(error);
    process.exitCode = 1;
  });
