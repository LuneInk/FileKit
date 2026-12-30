const { test } = require('node:test');
const assert = require('node:assert/strict');
const { componentFixture } = require('./component-fixture.cjs');
test('a declined pause, resume or cancel never reports success and refreshes the record', async t => {
  let refreshes = 0;
  const record = { task_id:'finished', state:'completed', output_files:[] };
  const tasks = {
    list:async () => {refreshes++;return {tasks:[record]};},
    pause:async () => ({paused:false}), resume:async () => ({resumed:false}),
  };
  const f = componentFixture('components/panels/TaskCenterPanel.vue', {}, {window:{engine:{
    tasks, cancelTask:async()=>({cancelled:false}), onNotification:()=>()=>{},
  }}});
  t.after(()=>f.dispose());
  await f.flush();
  for (const action of ['pause','resume','cancel']) {
    const before=refreshes;
    await f.state.act(action, {...record,state:action==='resume'?'paused':'running'});
    await f.flush();
    assert.match(f.state.message,/未生效/);
    assert.ok(refreshes>before);
    assert.equal(f.state.records[0].state,'completed');
  }
});

test('task history distinguishes a probe from quick scans and a full scan for review', t => {
  const f=componentFixture('components/panels/TaskCenterPanel.vue',{}, {window:{engine:{
    tasks:{list:async()=>({tasks:[]})},onNotification:()=>()=>{},
  }}});
  t.after(()=>f.dispose());
  assert.equal(f.state.title({method:'scan_split.probe_page',task_id:'probe_1'}),'单页测试');
  assert.equal(f.state.title({method:'scan_split.scan_only',task_id:'scan_only_2'}),'快速扫描');
  assert.equal(f.state.title({method:'scan_split.scan_only',task_id:'scan_review_3'}),'全量扫描并复核');
});
test('task center hides old refresh responses and retries only an explicit terminal task', async () => {
  const requests = [], actions = [];
  const tasks = { list: () => new Promise(r => requests.push(r)), retry: async id => actions.push(id), pause: async () => {}, resume: async () => {} };
  const f = componentFixture('components/panels/TaskCenterPanel.vue', {}, { window: { engine: { tasks, onNotification: () => () => {} } } });
  try {
    const next = f.state.refresh(); requests.at(-1)({ tasks: [{ task_id: 'new', state: 'failed', can_retry: true, output_files: [] }] }); await next;
    requests[0]({ tasks: [{ task_id: 'old', state: 'completed', output_files: [] }] }); await f.flush();
    assert.equal(f.state.records[0].task_id, 'new');
    await f.state.act('retry', f.state.records[0]);
    assert.deepEqual(actions, ['new']);
    for (const resolve of requests.slice(2)) resolve({ tasks: [] });
  } finally { f.dispose(); }
});
test('task center shows storage failure and does not claim an empty successful list', async () => {
  const f = componentFixture('components/panels/TaskCenterPanel.vue', {}, { window: { engine: { tasks: { list: async () => ({ tasks: [], storage_error: '任务文件损坏' }) }, onNotification: () => () => {} } } });
  await f.state.refresh(); await f.flush();
  assert.match(f.state.error, /任务文件损坏/); f.dispose();
});
