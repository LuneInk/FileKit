const test = require('node:test');
const assert = require('node:assert/strict');
const { componentFixture } = require('./component-fixture.cjs');

const valid = {valid:true, page_count:2, message:'OK'};
const sameNames = async files => files.map(old => ({ old, new: old }));
const tick = () => new Promise(resolve => setImmediate(resolve));
function deferred() {
  let resolve;
  const promise = new Promise(done => { resolve=done; });
  return {resolve, promise};
}
function fixture(t, panel, engine, desktop = {}) {
  const f = componentFixture('components/panels/'+panel+'Panel.vue', {}, { structuredClone, window: {
    setTimeout, clearTimeout, addEventListener() {}, removeEventListener() {},
    desktopAPI:desktop, engine:{onNotification:()=>()=>{}, ...engine},
  } });
  t.after(() => f.dispose());
  for (const key of ['success','error','info']) f.state.toast[key]=()=>{};
  return f.state;
}

test('scan accepts one PDF and one reference in a single drop, with a single validation', async t => {
  let drop, calls=0;
  const state=fixture(t,'ScanSplit',{
    pdfSplit:{async validate(){calls++;return valid;}},
    scanSplit:{async previewReference(){return {ok:false};}},
  },{onFileDrop(fn){drop=fn; return ()=>{};}});
  state.tuneResult={title:'old preview',lines:[]};
  drop(['C:\\docs\\stamp.PNG','C:\\docs\\doc.Pdf']);
  await tick();
  assert.equal(state.pdfPath,'C:\\docs\\doc.Pdf');
  assert.equal(state.referenceImage,'C:\\docs\\stamp.PNG');
  assert.equal(calls,1);
  assert.equal(state.tuneResult,null);
  assert.equal(state.quickScanPageLimit,2);
  state.roiDialogOpen=true;
  drop(['C:\\docs\\other.pdf']);
  assert.equal(state.pdfPath,'C:\\docs\\doc.Pdf');
  state.roiDialogOpen=false;
  state.opts.qrcode_use_roi=true;
  state.opts.reference_roi=[10,10,70,70];
  await state.clearReference();
  await tick();
  assert.equal(state.referenceImage,'');
  assert.equal(state.pdfPath,'C:\\docs\\doc.Pdf');
  assert.equal(state.opts.qrcode_use_roi,false);
  assert.equal(state.opts.reference_roi,null);
  assert.equal(state.snapshotScanWorkspace().sources.length,1);
});

test('cancelled scans do not pop up a dialog over another panel or present a success result', async t => {
  let notify;
  const state=fixture(t,'ScanSplit',{onNotification(fn){notify=fn;return ()=>{};}});
  let alerts=0;
  state.dialog.alert=()=>{alerts++;};
  state.startTask('scan_only_1');
  notify({method:'task.complete',params:{task_id:'scan_only_1',ok:false,cancelled:true,task_type:'scan_only',result:{total_pages:10,marker_pages:[0]}}});
  await tick();
  assert.equal(alerts,0);
  assert.doesNotMatch(state.tuneResult?.title||'',/完成/);
  assert.equal(state.taskBusy,false);
});

test('scan refreshes the same file on explicit reselection without double validation', async t => {
  let calls=0;
  const state=fixture(t,'ScanSplit',{pdfSplit:{async validate(){calls++;return valid;}}},
    {openFileDialog:async()=>['C:\\docs\\doc.pdf']});
  await state.pickPdf();
  await tick();
  assert.equal(calls,1);
  await state.pickPdf();
  await tick();
  assert.equal(calls,2);
});

test('PDF validation reserves repeated drops and disables execution until validation is complete', async t => {
  const request = deferred();
  let count=0;
  const state=fixture(t,'PdfSplit',{pdfSplit:{validate(){count++;return request.promise;}}});
  state.files=[{path:'old.pdf',valid:true}];
  const first=state.appendFiles(['C:\\docs\\A.pdf','C:\\docs\\A.pdf']);
  const second=state.appendFiles(['c:\\docs\\a.pdf']);
  await tick();
  const runnable=state.canRun;
  request.resolve(valid);
  await Promise.all([first,second]);
  assert.equal(count,1);
  assert.equal(runnable,false);
  assert.equal(state.files.length,2);
  assert.equal(state.canRun,true);
});

test('PDF clear discards pending validation even if the same file is re-added', async t => {
  const delayed=deferred();
  let count=0;
  const state=fixture(t,'PdfSplit',{pdfSplit:{validate:()=>++count===1?delayed.promise:Promise.resolve(valid)}});
  const old=state.appendFiles(['a.pdf']);
  await tick();
  state.clearFiles();
  const current=state.appendFiles(['a.pdf']);
  delayed.resolve({...valid,page_count:99});
  await Promise.all([current,old]);
  assert.equal(state.files.length,1);
  assert.equal(state.files[0].pageCount,2);
});

for (const action of ['clearFiles','removeFile']) test('late PDF previews cannot restore removed rows after '+action,async t=>{
  const response=deferred();
  const state=fixture(t,'PdfSplit',{pdfSplit:{validate:async()=>valid,previewMany:()=>response.promise}});
  await state.appendFiles(['a.pdf']);
  const preview=state.refreshPreview();
  assert.equal(state.previewing,true);
  state[action](0);
  response.resolve({plans:{'a.pdf':{valid:true,outputs:[]}},lines:['retired output']});
  await preview;
  assert.equal(state.files.length,0);
  assert.equal(state.previewing,false);
  assert.equal(state.hasPreview,false);
  assert.equal(state.previewLines.length,0);
  assert.equal(state.canRun,false);
});

test('custom base name precedes shared numbering and removing a rule updates both editors',async t=>{
  const state=fixture(t,'Rename',{rename:{preview:sameNames}});
  state.appendFiles(['a.pdf','b.pdf']);
  const number={type:'insert_number',start:7,step:2,digits:3,position:'后缀'};
  state.insertTabRules=[number];
  state.updateCustomEditorRules([...state.customEditorRules,{type:'uniform_name',base_name:'合同'}]);
  assert.deepEqual(Array.from(state.bridgeRules, r=>r.type),['uniform_name','insert_number']);
  assert.equal(state.canRun,false);
  await state.doPreview();
  assert.equal(state.canRun,true);
  state.removeRule('uniform_name');
  assert.equal(state.bridgeRules.length,1);
  state.removeRule('insert_number');
  assert.equal(state.customEditorRules.length,0);
  assert.equal(state.insertTabRules.length,0);
  assert.equal(state.canRun,false);
  state.insertTabRules=[{...number,digits:256}];
  assert.match(state.error,/编号位数/);
  assert.equal(state.canRun,false);
});

test('same folder preview collisions block only in-place execution and clear on the next valid preview', async t=>{
  const state=fixture(t,'Rename',{rename:{preview:async files=>files.map(old=>({old,new:'合同.pdf'}))}});
  state.appendFiles(['C:\\docs\\one.pdf','c:/Docs/two.pdf']);
  state.updateCustomEditorRules([{type:'uniform_name',base_name:'合同'}]);
  await state.doPreview();
  assert.match(state.error,/添加编号/);
  assert.equal(state.canRun,false);
  state.outputDir='C:\\out';
  assert.equal(state.canRun,true);
  assert.equal(state.error,'');
  state.outputDir='';
  state.toggleOne('c:/Docs/two.pdf',false);
  await state.doPreview();
  assert.equal(state.canRun,true);
  assert.equal(state.error,'');
});

test('undo maps selection and file sizes back without selecting untouched rows', async t=>{
  const state=fixture(t,'Rename',{rename:{
    preview:sameNames,
    undo:async()=>({restored:[{from:'after.pdf',to:'before.pdf'}],failed:[]}),
  }},{statPaths:async paths=>paths.map(path=>({ok:true,value:{isFile:true,path,size:path==='skip.pdf'?999:123}}))});
  state.dialog.confirm=async()=>true;
  state.appendFiles(['after.pdf','skip.pdf']);
  state.toggleOne('skip.pdf',false);
  state.undoToken='task';
  state.lastOperations=[{success:true,new_path:'after.pdf',original_path:'before.pdf'}];
  await tick();
  await state.undo();
  await tick();
  assert.deepEqual([...state.selected],['before.pdf']);
  assert.equal(state.fileSizes.get('before.pdf'),123);
  assert.equal(state.fileSizes.has('after.pdf'),false);
  assert.equal(state.fileSizes.get('skip.pdf'),999);
  assert.equal(state.canUndo,false);
});

test('rename distinguishes unchanged files, replaces stale feedback and confirms the actual undo batch', async t=>{
  const state=fixture(t,'Rename',{rename:{
    preview:sameNames,
    execute:async()=>({total:2,successful:2,failed:0,unchanged:1,undo_token:'t',operations:[
      {success:true,operation_type:'overwrite',original_path:'a.png',new_path:'b.png'},
      {success:true,operation_type:'overwrite',original_path:'skip.png',new_path:'skip.png'},
    ]}),
    undo:async()=>({restored:[{from:'b.png',to:'a.png'}],failed:[]}),
  }});
  let confirmMessage;
  const notes=[];
  state.toast.success=message=>{notes.push(message);return 42;};
  state.toast.dismiss=id=>{assert.equal(id,42); notes.pop();};
  state.dialog.confirm=async ({message})=>{confirmMessage=message;return true;};
  state.appendFiles(['a.png','skip.png']);
  notes.length=0;
  state.insertTabRules=[{type:'insert_text',text:'test'}];
  await state.doPreview();
  await state.execute();
  assert.match(state.renameBannerMessage,/已重命名 1 个文件，1 个文件名未改变/);
  assert.equal(state.lastOperations.length,1);
  await state.undo();
  assert.match(confirmMessage,/1 个文件/);
  assert.match(confirmMessage,/b.png.*a.png/);
  assert.deepEqual(notes,['已撤销 1 个文件的操作']);
  assert.equal(state.canUndo,false);
});

test('unchanged names from an older engine are not shown as a change, edits reset the summary',async t=>{
  const state=fixture(t,'Rename',{rename:{
    preview:sameNames,
    execute:async()=>({total:1,successful:1,failed:0,operations:[
      {success:true,operation_type:'overwrite',original_path:'a.png',new_path:'a.png'},
    ]}),
  }});
  state.appendFiles(['a.png']);
  state.insertTabRules=[{type:'insert_text',text:'a'}];
  await state.doPreview();
  await state.execute();
  assert.equal(state.renameBannerMessage,'1 个文件名未改变');
  assert.equal(state.canUndo,false);
  state.insertTabRules=[{type:'insert_text',text:'b'}];
  await tick();
  assert.equal(state.summary,null);
});

test('rename execution failure stays visible through background preview until retry', async t=>{
  let fail=true;
  const state=fixture(t,'Rename',{rename:{
    preview:async()=>[{old:'a.png',new:'b.png'}],
    execute:async()=>{if(fail) throw Error('write denied');return {successful:1,failed:0,total:1,operations:[]};}
  }});
  state.appendFiles(['a.png']);
  state.insertTabRules=[{type:'insert_text',text:'test'}];
  await state.doPreview();
  assert.equal(state.canRun,true);
  await state.execute();
  await state.doPreview();
  assert.match(state.error,/write denied/);
  fail=false;
  await state.execute();
  assert.equal(state.error,'');
  assert.equal(state.summary.successful,1);
});

test('rename never treats a copy as an in-place move when the output changes during execution',async t=>{
  const result=deferred();
  const state=fixture(t,'Rename',{rename:{preview:sameNames,execute:()=>result.promise}});
  state.appendFiles(['a.png']);
  state.insertTabRules=[{type:'insert_text',text:'test'}];
  state.outputDir='out';
  await state.doPreview();
  const pending=state.execute();
  state.outputDir='';
  result.resolve({successful:1,failed:0,total:1,operations:[{success:true,original_path:'a.png',new_path:'out/b.png'}]});
  await pending;
  assert.equal(state.files[0],'a.png');
});

test('PDF auto-preview waits for the final batch, including a trailing invalid input', async t => {
  const calls = [];
  const state = fixture(t, 'PdfSplit', {pdfSplit: {
    validate: async path => path === 'bad.pdf' ? {...valid, valid:false} : valid,
    previewMany: async (files, cfg) => {
      calls.push([[...files], cfg.file_prefix]);
      return {plans:{'a.pdf':{valid:true, outputs:[]}}, lines:[cfg.file_prefix + 'a_part1.pdf']};
    },
  }});
  const first = state.appendFiles(['a.pdf']);
  const last = state.appendFiles(['bad.pdf']);
  await Promise.all([first, last]);
  assert.equal(state.pendingPaths.size, 0);
  assert.ok(state.previewTimer);
  await new Promise(resolve => setTimeout(resolve, 300));
  assert.deepEqual(calls, [[['a.pdf'], '']]);
  assert.equal(state.previewStale, false);
  state.filePrefix = '票据-';
  await tick();
  assert.equal(state.previewStale, true);
  await new Promise(resolve => setTimeout(resolve, 300));
  assert.equal(state.previewStale, false);
  assert.deepEqual(calls[1], [['a.pdf'], '票据-']);
});

test('rename rule moves invalidate the preview immediately and reject older responses', async t => {
  const old = deferred();
  const executed = [];
  let count = 0;
  const state = fixture(t, 'Rename', {rename:{
    preview: async (files, rules) => {
      if (++count === 2) return old.promise;
      return [{old:files[0], new:rules[0].type === 'replace_text' ? 'ab.pdf' : 'ac.pdf'}];
    },
    execute: async (files, rules) => {
      executed.push(Array.from(rules, rule => rule.type));
      return {total:1, successful:1, failed:0, operations:[]};
    },
  }});
  state.appendFiles(['a.pdf']);
  state.insertTabRules = [{type:'insert_text', text:'b'}];
  state.replaceTabRules = [{type:'replace_text', find:'b', replace:'c'}];
  await state.doPreview();
  assert.equal(state.previewMap.get('a.pdf'), 'ac.pdf');
  const delayed = state.doPreview();
  state.moveRule('replace_text', -1);
  assert.equal(state.previewMap.size, 0);
  assert.equal(state.canRun, false);
  await state.execute();
  assert.equal(executed.length, 0);
  await new Promise(resolve => setTimeout(resolve, 300));
  old.resolve([{old:'a.pdf', new:'ac.pdf'}]);
  await delayed;
  assert.equal(state.previewMap.get('a.pdf'), 'ab.pdf');
  assert.equal(state.canRun, true);
  await state.execute();
  assert.deepEqual(executed, [['replace_text', 'insert_text']]);
  state.updateCustomEditorRules([{type:'uniform_name', base_name:'合同'}]);
  assert.deepEqual(Array.from(state.bridgeRules, r => r.type), ['uniform_name','replace_text','insert_text']);
});

test('rename refuses incomplete previews and a retry uses the current file order', async t => {
  let bad = true;
  const state = fixture(t, 'Rename', {rename:{
    preview: async files => bad ? [{old:'other.pdf',new:'other-new.pdf'}] : sameNames(files),
  }});
  state.appendFiles(['a.pdf']);
  state.insertTabRules = [{type:'insert_text',text:'b'}];
  await state.doPreview();
  assert.match(state.error, /不一致/);
  assert.equal(state.canRun, false);
  bad = false;
  await state.doPreview();
  assert.equal(state.error, '');
  assert.equal(state.canRun, true);
});
