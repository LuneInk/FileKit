'use strict';
// Test harness only. The application obtains the same file identities from the Tauri host.
const { spawn } = require('node:child_process');
const { randomBytes } = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');
const { EventEmitter, once } = require('node:events');
const { createInterface } = require('node:readline');

const root = path.resolve(__dirname, '..');
const executable = path.join(root, 'target/release/file-toolbox-tauri.exe');
const fixtures = path.join(root, 'tests/fixtures/native');

function identity(file) {
  const stat = fs.statSync(file, { bigint: true });
  return {
    canonical: fs.realpathSync.native(file),
    dev: String(stat.dev & 0xffffffffn),
    ino: String(stat.ino),
    size: String(stat.size),
    mtime_ns: String(stat.mtimeNs),
  };
}
function grants(inputs, output) {
  // Tauri keeps the requested input spelling, but grants the resolved output directory.
  const directory = output && identity(output);
  return {
    _input_identities: Object.fromEntries(inputs.map((f) => [f, identity(f)])),
    _output_identities: directory ? { [directory.canonical]: directory } : {},
  };
}

class Worker extends EventEmitter {
  constructor(exe, folder, preview = false) {
    super();
    this.seq = 0;
    this.token = randomBytes(32).toString('hex');
    this.completions = new Map();
    this.pending = new Map();
    const env = {
      ...process.env,
      APPDATA: folder,
      LOCALAPPDATA: folder,
      FILE_TOOLBOX_ENGINE_TOKEN: this.token,
      FILE_TOOLBOX_PREVIEW_ENGINE: preview ? '1' : '0',
      PATH: path.join(process.env.SystemRoot, 'System32'),
    };
    for (const key of ['PYTHONPATH', 'PYTHONHOME', 'VIRTUAL_ENV', 'FILE_TOOLBOX_PYTHON']) delete env[key];
    const child = (this.child = spawn(exe, ['--engine-worker'], { cwd: folder, windowsHide: true, env }));
    this.exited = once(child, 'close');
    this.ready = this.wait('ready', 20000);
    child.stderr.on('data', (chunk) => process.stderr.write(chunk));
    child.stdin.on('error', (err) => this.emit('stopped', err));
    createInterface({ input: child.stdout }).on('line', (line) => {
      const msg = JSON.parse(line);
      if ('id' in msg) {
        const action = this.pending.get(msg.id);
        this.pending.delete(msg.id);
        if (action) {
          clearTimeout(action.timer);
          if (msg.error) action.reject(Object.assign(new Error(msg.error.message), { code: msg.error.code }));
          else action.resolve(msg.result);
        }
        return;
      }
      if (msg.method === 'task.complete') {
        this.completions.set(msg.params.task_id, msg.params);
        this.emit('done-' + msg.params.task_id, msg.params);
      }
      this.emit(msg.method, msg.params);
    });
    child.on('error', (err) => this.emit('stopped', err));
    child.on('close', (code) => {
      const err = new Error('Native worker closed, exit code ' + code);
      this.emit('stopped', err);
      for (const { reject, timer } of this.pending.values()) {
        clearTimeout(timer);
        reject(err);
      }
      this.pending.clear();
    });
  }
  wait(event, timeout = 60000) {
    return new Promise((resolve, reject) => {
      const fail = (e) => {
        cleanup();
        reject(e);
      };
      const success = (p) => {
        cleanup();
        resolve(p);
      };
      const timer = setTimeout(() => fail(new Error('Timeout waiting for ' + event)), timeout);
      const cleanup = () => {
        clearTimeout(timer);
        this.off('stopped', fail);
        this.off(event, success);
      };
      this.on(event, success);
      this.on('stopped', fail);
    });
  }
  request(method, params = {}, auth = this.token) {
    const id = ++this.seq;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error('Timeout calling ' + method));
      }, 90000);
      this.pending.set(id, { resolve, reject, timer });
      this.child.stdin.write(JSON.stringify({ jsonrpc: '2.0', method, params, auth, id }) + '\n');
    });
  }
  async done(id) {
    const result = this.completions.get(id) ?? (await this.wait('done-' + id, 120000));
    this.completions.delete(id);
    return result;
  }
  async task(method, params) {
    const { task_id } = await this.request(method, params);
    const done = await this.done(task_id);
    if (!done.ok) throw new Error(done.error || 'Task failed ' + task_id);
    return done.result;
  }
  async close() {
    if (this.child.exitCode !== null || this.child.killed) return this.exited;
    const timer = setTimeout(() => this.child.kill(), 12000);
    try {
      await this.request('shutdown');
      const [code] = await this.exited;
      if (code !== 0) throw new Error('Abnormal shutdown, exit code ' + code);
    } finally {
      clearTimeout(timer);
      if (this.child.exitCode === null) this.child.kill();
    }
  }
}
module.exports = { Worker, identity, grants, root, fixtures, executable };
