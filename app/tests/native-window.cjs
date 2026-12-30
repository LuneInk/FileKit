'use strict';
// Windows WebView2 integration fixture. All state and document selections are
// confined to this test's unique temporary profile. No test IPC is shipped.
const { chromium } = require('playwright-core');
const { spawn, execFile } = require('node:child_process');
const { promisify } = require('node:util');
const { once } = require('node:events');
const { setTimeout: sleep } = require('node:timers/promises');
const net = require('node:net');
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const assert = require('node:assert/strict');
const { executable, fixtures } = require('../../scripts/native_worker.cjs');
// A tester can handle pickers and orderly window close on machines that
// restrict automation of system dialogs. Assertions and inputs stay identical.
const interactive = process.env.FILEKIT_INTERACTIVE === '1';

async function localPort() {
  const server = net.createServer().listen(0, '127.0.0.1');
  await once(server, 'listening');
  const port = server.address().port;
  server.close();
  await once(server, 'close');
  return port;
}
async function launch(folder, exe = executable) {
  const port = await localPort();
  const url = 'http://127.0.0.1:' + port;
  const child = spawn(exe, [], {
    cwd: folder,
    windowsHide: true,
    env: {
      ...process.env,
      APPDATA: folder,
      LOCALAPPDATA: folder,
      WEBVIEW2_USER_DATA_FOLDER: path.join(folder, 'browser'),
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS:
        '--remote-debugging-address=127.0.0.1 --remote-debugging-port=' + port + ' --no-first-run',
    },
  });
  const exited = once(child, 'close');
  child.stderr.on('data', (text) => process.stderr.write(text));
  child.stdout.resume();
  let browser;
  try {
    let ready = false;
    for (let i = 0; i < 150; i++) {
      if (child.exitCode !== null) throw new Error('App closed early. Check the single-instance lock.');
      const pages = await fetch(url + '/json/list', { signal: AbortSignal.timeout(1000) })
        .then((r) => r.json())
        .catch(() => []);
      if (pages.some((p) => p.type === 'page' && p.url.includes('tauri.localhost'))) {
        ready = true;
        break;
      }
      await sleep(120);
    }
    assert.ok(ready, 'WebView2 did not open the packaged frontend');
    browser = await chromium.connectOverCDP(url, { timeout: 10000 });
    let page;
    for (let i = 0; i < 60 && !page; i++) {
      page = browser
        .contexts()
        .flatMap((c) => c.pages())
        .find((p) => p.url().includes('tauri.localhost'));
      if (!page) await sleep(100);
    }
    assert.ok(page);
    page.setDefaultTimeout(12000);
    const errors = [];
    page.on('pageerror', (err) => errors.push(err.message));
    await page.waitForFunction(() => window.desktopAPI && window.engine);
    await page.waitForFunction(async () => {
      try {
        return (await window.engine.ping()).pong;
      } catch {
        return false;
      }
    });
    const close = async () => {
      try {
        if (interactive) {
          console.log('CLOSE FileKit normally (Alt+F4)');
          await Promise.race([exited, sleep(180000, undefined, { ref: false })]);
          assert.equal(child.exitCode, 0, 'Application did not close cleanly');
          return;
        }
        await promisify(execFile)(
          'powershell.exe',
          [
            '-NoLogo',
            '-NoProfile',
            '-NonInteractive',
            '-Command',
            '(Get-Process -Id ' + child.pid + ' -ErrorAction Stop).CloseMainWindow()',
          ],
          { windowsHide: true },
        );
        await Promise.race([exited, sleep(8000, undefined, { ref: false })]);
        assert.equal(child.exitCode, 0, 'Application did not close cleanly');
      } finally {
        if (child.exitCode === null) child.kill();
        await browser.close().catch(() => {});
        await exited;
      }
    };
    return { page, child, close, errors };
  } catch (e) {
    await browser?.close().catch(() => {});
    if (child.exitCode === null) child.kill();
    await exited;
    throw e;
  }
}
async function run(suite, exe) {
  const folder = fs.mkdtempSync(path.join(os.tmpdir(), 'FileKit-WebView2-'));
  const out = path.join(folder, '输出');
  const source = path.join(folder, '测试样本');
  fs.mkdirSync(out);
  fs.cpSync(fixtures, source, { recursive: true });
  const evidence = process.env.FILEKIT_EVIDENCE;
  if (evidence) fs.mkdirSync(evidence, { recursive: true });
  const start = async () => {
    const w = await launch(folder, exe);
    const snap = async (name) => {
      if (evidence) await w.page.screenshot({ path: path.join(evidence, name + '.png'), scale: 'css' });
    };
    async function choose(button, selection) {
      if (interactive) {
        // WebView2 can report focus while a Windows picker is still open.
        // Observe the real dialog promise once, without synthesizing a
        // selection, granting access, or changing the result sent to Vue.
        const directory = fs.statSync(selection).isDirectory();
        const result = await w.page.evaluateHandle((method) => {
          const api = window.desktopAPI;
          const original = api[method];
          const observed = { done: false, value: null };
          api[method] = (...args) => {
            api[method] = original;
            const request = original.apply(api, args);
            request.then(
              value => { observed.value = value; observed.done = true; },
              () => { observed.done = true; },
            );
            return request;
          };
          return observed;
        }, directory ? 'openDirectoryDialog' : 'openFileDialog');
        try {
          await button.click();
          console.log('SELECT', selection);
          await w.page.waitForFunction(state => state.done, result, { timeout: 180000 });
          const { value } = await result.jsonValue();
          assert.deepEqual(value, directory ? selection : [selection], 'Unexpected native picker selection');
        } finally {
          await result.dispose();
        }
        return;
      }
      await button.click();
      await promisify(execFile)(
        'powershell.exe',
        [
          '-NoProfile',
          '-NonInteractive',
          '-ExecutionPolicy',
          'Bypass',
          '-File',
          path.join(__dirname, 'native-dialog.ps1'),
          '-AppPid',
          String(w.child.pid),
          '-Selection',
          selection,
        ],
        { windowsHide: true, timeout: 18000 },
      );
    }
    return { ...w, folder, out, source, snap, choose };
  };
  try {
    const app = await start();
    try {
      await suite(app, start);
      assert.deepEqual(app.errors, []);
    } catch (e) {
      console.error('Interface check failed', e);
      if (!app.page.isClosed()) {
        await app.snap('failure').catch(() => {});
        console.error(
          (
            await app.page
              .locator('body')
              .innerText()
              .catch(() => '')
          ).slice(-1300),
        );
      }
      throw e;
    } finally {
      if (app.child.exitCode === null) await app.close();
    }
  } finally {
    fs.rmSync(folder, { recursive: true, force: true, maxRetries: 10, retryDelay: 250 });
  }
}
module.exports = { run };
