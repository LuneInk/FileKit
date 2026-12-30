'use strict';
// Three launches of one disposable WebView2 profile. No downloads, installs or system-wide changes.
const assert = require('node:assert/strict');
const path = require('node:path');
const { run } = require('./native-window.cjs');
const currentVersion = require('../package.json').version;

async function settings(page) {
  await page.getByRole('button', { name: '设置', exact: true }).click();
  await page.getByRole('tab', { name: '更新', exact: true }).click();
  const toggle = page.getByRole('switch', { name: '启动时自动检查更新', exact: true });
  await toggle.waitFor();
  return toggle;
}

const status = page => page.evaluate(() => window.desktopAPI.update.getStatus());

async function waitForResult(page) {
  const deadline = Date.now() + 55000;
  do {
    const checked = await status(page);
    if (['up-to-date', 'available', 'error'].includes(checked.state)) return checked;
    await page.waitForTimeout(200);
  } while (Date.now() < deadline);
  throw new Error('Timed out waiting for native update status');
}

async function result(page) {
  const checked = await waitForResult(page);
  assert.equal(checked.current, currentVersion);
  if (checked.state === 'error') {
    await page.getByRole('button', { name: '打开发布页' }).waitFor();
    if (process.env.FILEKIT_REQUIRE_ONLINE === '1') throw Error(checked.error);
  } else {
    assert.match(checked.latest, /^\d+(?:\.\d+){1,3}$/);
    assert.match(checked.url, /^https:\/\/github\.com\//);
  }
  console.log('Check', checked.packageType, checked.state, checked.current, checked.latest, checked.error || '');
  return checked;
}

async function suite(first, start) {
  const toggle = await settings(first.page);
  assert.equal(await toggle.getAttribute('aria-checked'), 'true');
  const initial = await result(first.page);
  await first.snap('updates-automatic');
  await toggle.focus();
  await first.page.keyboard.press('Space');
  assert.equal(await toggle.getAttribute('aria-checked'), 'false');
  await first.close();

  const second = await start();
  try {
    const off = await settings(second.page);
    assert.equal(await off.getAttribute('aria-checked'), 'false');
    await second.page.waitForTimeout(6500);
    const idle = await status(second.page);
    assert.ok(['idle', 'unsupported'].includes(idle.state), 'Disabled startup made an update check');
    assert.equal(idle.packageType, initial.packageType);
    await second.snap('updates-disabled');
    await second.page.getByRole('button', { name: '检查更新', exact: true }).click();
    await result(second.page);
    await second.snap('updates-manual');
    await off.click();
    assert.equal(await off.getAttribute('aria-checked'), 'true');
    assert.deepEqual(second.errors, []);
  } finally { await second.close(); }

  const third = await start();
  try {
    // Leave Settings closed for the startup check. A later mount must see its result.
    await waitForResult(third.page);
    const restored = await settings(third.page);
    assert.equal(await restored.getAttribute('aria-checked'), 'true');
    await result(third.page);
    await third.snap('updates-restored');
    assert.deepEqual(third.errors, []);
  } finally { await third.close(); }
  console.log('PASS startup, keyboard opt-out, manual check, preference persistence and re-enable');
}
run(suite, process.argv[2] && path.resolve(process.argv[2])).catch(error => {
  console.error(error);
  process.exitCode = 1;
});
