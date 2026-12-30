'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const config = require('../src-tauri/tauri.conf.json');

async function policy(mode) {
  const { build } = await import('vite');
  const result = await build({
    configFile: path.resolve(__dirname,'../vite.renderer.config.ts'),
    mode, logLevel:'silent', build:{ write:false, minify:false },
  });
  const index = [result].flat().flatMap(item=>item.output)
    .find(item=>item.type==='asset' && item.fileName==='index.html');
  assert.ok(index, 'Renderer build should emit index.html');
  const policies = [...String(index.source).matchAll(/http-equiv="Content-Security-Policy"\s+content="([^"]+)"/gi)];
  assert.equal(policies.length,1);
  return policies[0][1];
}

test('every build uses the same constrained WebView2 IPC and preview policy', async () => {
  const tauri = await policy('tauri');
  assert.equal(tauri,config.app.security.csp);
  assert.match(tauri,/connect-src [^;]*http:\/\/ipc\.localhost\b/);
  assert.match(tauri,/img-src [^;]*http:\/\/file-toolbox-preview\.localhost\b/);
  assert.doesNotMatch(tauri,/localhost:\*|127\.0\.0\.1|ws:\/\//);
  assert.equal(await policy('production'), tauri);
});
