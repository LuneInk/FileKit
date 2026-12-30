'use strict';
// npm run test:native:ui after a native release build. This selects only the
// generated files in native-window.cjs through the real Windows picker.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { setTimeout: delay } = require('node:timers/promises');
const { run } = require('./native-window.cjs');

async function onDisk(condition, label) {
  for (let i = 0; i < 150; i++) {
    if (condition()) return;
    await delay(80);
  }
  throw new Error('Missing expected result ' + label);
}

function controls(page) {
  const button = (name) => page.getByRole('button', { name, exact: typeof name === 'string' });
  const text = (value) =>
    page
      .getByText(value, { exact: typeof value === 'string' })
      .filter({ visible: true })
      .first()
      .waitFor({ timeout: 25000 });
  const nav = async (label) => {
    await page.locator('nav [aria-label="' + label + '"]').click();
    await page.waitForFunction(
      (label) =>
        document.querySelector('nav [aria-label="' + label + '"]')?.classList.contains('active') ||
        document.querySelector('nav [aria-label="' + label + '"]')?.getAttribute('aria-current') === 'page',
      label,
    );
  };
  const picked = (id, path) =>
    page.waitForFunction(({ id, path }) => document.getElementById(id)?.value === path, { id, path });
  return { button, text, nav, picked };
}

function checkOutput(out) {
  return async (name, count) => {
    const find = () => fs.readdirSync(out).filter((file) => file.startsWith(name) && file.endsWith('.pdf'));
    await onDisk(() => find().length === count, name);
    for (const file of find()) {
      const bytes = fs.readFileSync(path.join(out, file));
      assert.equal(bytes.subarray(0, 5).toString(), '%PDF-');
      assert.ok(bytes.subarray(-12).includes('%%EOF'));
    }
  };
}

async function longSample({ folder, source }, marks) {
  const { Worker, executable, grants } = require('../../scripts/native_worker.cjs');
  const sandbox = path.join(folder, '长文档样本生成');
  fs.mkdirSync(sandbox);
  const worker = new Worker(path.resolve(process.argv[2] || executable), sandbox);
  try {
    await worker.ready;
    const result = await worker.task('pdf_tools.run', {
      files: [marks], action: 'assemble',
      options: {
        pages: Array.from({ length: 36 }, (_, i) => ({ source: 0, index: i % 6 })),
        filename: '长批次', output_dir: source,
      },
      ...grants([marks], source),
    });
    return result.output_files[0];
  } finally {
    await worker.close();
  }
}

async function selectStampArea(page, snap, name) {
  const image = page.getByAltText('参考页大图', { exact: true });
  await image.waitFor();
  await image.evaluate((el) => el.decode());
  await page.getByRole('dialog').getByRole('button', { name: '适应窗口' }).click();
  const area = await image.boundingBox();
  assert.ok(area?.width && area?.height);
  const { x, y, width, height } = area;
  await page.mouse.move(x + width * 0.62, y + height * 0.045);
  await page.mouse.down();
  await page.mouse.move(x + width * 0.89, y + height * 0.24, { steps: 12 });
  await page.mouse.up();
  await page.locator('[role="dialog"] .roi-box').waitFor();
  const surface = page.locator('.roi-dialog');
  const color = await surface.evaluate((el) => getComputedStyle(el).backgroundColor);
  assert.match(color, /^rgb\(/, 'The reference editor should have an opaque background');
  await snap(name);
  await page.getByRole('dialog').getByRole('button', { name: '确定', exact: true }).click();
  await page.getByRole('dialog').waitFor({ state: 'hidden' });
}

async function reviewHints({ page, source, choose, snap }) {
  const { button, text, picked } = controls(page);
  const file = path.join(source, '08-review-hints.pdf');
  await choose(button('选择 PDF'), file);
  await picked('scan-pdf', file);
  await page.getByAltText('源文件第 1 页', { exact: true }).waitFor();
  await button('全量扫描并复核').click();
  await text('分段复核');
  await button('确认导出 3 份').waitFor();
  const filter = page.locator('.suspect-filter:visible');
  await filter.click();
  assert.equal(await filter.getAttribute('aria-pressed'), 'true');
  // TransitionGroup keeps the old cards mounted during their exit animation.
  await page.waitForFunction(() => document.querySelectorAll('.scan-review .page-card').length === 4);
  const displayed = page.locator('.marker-toggle:visible');
  assert.deepEqual(await displayed.evaluateAll(items => items.map(b => b.dataset.reviewPage)), ['0', '1', '2', '4']);
  await page.locator('button.page-hint').filter({ hasText: '印章或矩形红框' }).waitFor();
  const damaged = page.locator('[data-review-page="2"]:visible');
  assert.equal(await damaged.getAttribute('aria-pressed'), 'false');
  await page.locator('button.page-hint').filter({ hasText: '二维码未解出' }).waitFor();
  await snap('04-review-hints');
  await damaged.click();
  await button('确认导出 4 份').waitFor();
  assert.equal(await damaged.getAttribute('aria-pressed'), 'true');
  await button('撤销修改').click();
  await button('确认导出 3 份').waitFor();
  assert.equal(await filter.getAttribute('aria-pressed'), 'true');
  await page.locator('button.page-hint').filter({ hasText: '二维码未解出' }).click();
  await page.locator('[data-review-page="5"]:visible').waitFor();
  await button('全部页面').waitFor();
  assert.equal(await button('全部页面').getAttribute('aria-pressed'), 'true');
  assert.equal(await displayed.count(), 6);
  assert.equal(await damaged.getAttribute('aria-pressed'), 'false');
  await button('返回参数').click();
  console.log('PASS review-only QR and borderline seal hints, edit, undo and view in context');
}

async function scanFlow(app) {
  const { page, source, choose, out, snap } = app;
  const { button, text, nav, picked } = controls(page);
  const checkFiles = checkOutput(out);
  await nav('扫描拆分');
  await reviewHints(app);
  const marks = path.join(source, '03-scan-markers.pdf');
  await choose(button('选择 PDF'), marks);
  await picked('scan-pdf', marks);
  await page.getByAltText('源文件第 1 页', { exact: true }).waitFor();
  await page.locator('#scan-quick-pages').waitFor();
  assert.equal(await page.locator('#scan-quick-pages').inputValue(), '3');
  assert.equal(await page.locator('#scan-prefix:visible').count(), 0);
  await snap('05-source');
  await page.locator('#scan-probe-page').fill('3');
  await page.getByAltText('源文件第 3 页', { exact: true }).waitFor();
  await button('印章').click();
  const local = page.getByRole('checkbox', { name: '局部识别' });
  await local.click();
  await text('框选第 3 页');
  await page.keyboard.press('Escape');
  await button('框选位置').waitFor();
  assert.equal(await local.isChecked(), false);
  await button('框选位置').click();
  await text('框选第 3 页');
  await selectStampArea(page, snap, '05-area');
  assert.equal(await local.isChecked(), true);
  await page.locator('summary:visible').filter({ hasText: '性能选项' }).click();
  const modes = page.getByRole('group', { name: '性能模式' });
  for (const name of ['智能', '节能', '高性能', '自定义']) {
    const mode = modes.getByRole('button', { name, exact: true });
    await mode.click();
    assert.equal(await mode.getAttribute('aria-pressed'), 'true');
    assert.equal(await page.getByRole('checkbox', { name: 'OpenCL 加速' }).count(), Number(name === '自定义'));
  }
  for (const label of ['多线程处理', 'OpenCL 加速']) {
    await page.getByRole('checkbox', { name: label }).check();
  }
  await button('测试单页').click();
  await text(/第 3 页.*单页测试完成，命中/);
  await page.locator('.source-preview .hit-box[data-kind="stamp"]').first().waitFor();
  await snap('05-stamp');
  await button('全量扫描并复核').click();
  await text('分段复核');
  const boxes = page.locator('.hit-box[data-kind="stamp"]:visible');
  await boxes.first().waitFor();
  await page.getByRole('checkbox', { name: '显示识别框' }).uncheck();
  await boxes.first().waitFor({ state: 'hidden' });
  await page.getByRole('checkbox', { name: '显示识别框' }).check();
  await boxes.first().waitFor();
  await button('不输出标记页').click();
  await text('输出 3 / 6 页');
  await snap('06-exclude');
  await button('撤销修改').click();
  await text('输出 6 / 6 页');
  await button('标记页 3').click();
  for (const count of [2, 1]) {
    await button('移除分隔标记').first().click();
    await button('标记页 ' + count).waitFor();
    assert.equal(await button('标记页 ' + count).getAttribute('aria-pressed'), 'true');
  }
  await button('撤销修改').click();
  await button('撤销修改').click();
  await button('全部页面').click();
  await button('合并第 1 份和下一份').click();
  await button('确认导出 2 份').waitFor();
  await page.locator('.marker-toggle:visible').nth(3).click();
  await button('确认导出 3 份').waitFor();
  await button('撤销修改').click();
  await button('确认导出 2 份').waitFor();
  await button('撤销修改').click();
  await button('确认导出 3 份').waitFor();
  await button('返回参数').click();
  await button('进入复核工作区').click();
  await text('分段复核');
  await boxes.first().waitFor();
  await page.locator('#scan-prefix').fill('发票');
  const folderButton = button('选择复核结果输出文件夹');
  await choose(folderButton, out);
  await page.waitForFunction(dir => document.querySelector('.export-path')?.title === dir, out);
  await snap('06-review');
  await button('确认导出 3 份').click();
  await text(/已输出 3 份/);
  await checkFiles('发票_', 3);
  await button('打开输出文件夹').waitFor();
  await button('复制结果').click();
  await text('结果已复制');
  await snap('06-exported');
  console.log('PASS current-page selection, Escape, detection, filter, undo, marker policy, merge and export');
  const long = await longSample(app, marks);
  await choose(button('拆分下一份 PDF'), long);
  await picked('scan-pdf', long);
  await page.locator('#scan-quick-pages').waitFor();
  assert.equal(await local.isChecked(), false);
  await page.locator('#scan-quick-pages').fill('6');
  await button('快速扫描').click();
  await text(/快速扫描完成.*前 6 页命中 3 页/);
  assert.equal(await button('直接复核').count(), 0);
  await button('全量扫描并复核').waitFor();
  assert.deepEqual(await page.locator('.hit-pages button').allTextContents(), ['1', '3', '5']);
  await button('查看第 3 页').click();
  await picked('scan-probe-page', '3');
  await page.getByAltText('源文件第 3 页', { exact: true }).waitFor();
  await page.locator('.source-preview .hit-box[data-kind="stamp"]').first().waitFor();
  await snap('05-quick');
  // A source file can remain valid while an external reference is replaced
  // in place. Edit only a dedicated copy in the generated fixture folder.
  const template = path.join(source, '外部参考.pdf');
  fs.copyFileSync(marks, template, fs.constants.COPYFILE_EXCL);
  await button('添加参考').click();
  await choose(button('选择参考'), template);
  await page.getByAltText('识别区域参考页', { exact: true }).waitFor();
  await button('展开框选').click();
  await selectStampArea(page, snap, '05-external');
  await page.locator('#scan-quick-pages').fill('36');
  await button('快速扫描').click();
  await text(/快速扫描完成.*全部 36 页命中 18 页/);
  const bytes = fs.readFileSync(template);
  bytes[20] ^= 1;
  fs.writeFileSync(template, bytes);
  await button('直接复核').click();
  await text(/参考文件已变化/);
  assert.equal(await button('直接复核').count(), 0);
  const visibleWarnings = () => page.getByText(/参考文件已变化/).filter({ visible: true }).count();
  assert.equal(await visibleWarnings(), 1);
  await page.getByRole('tab', { name: '原件预览' }).click();
  await button('查看参考').waitFor();
  assert.equal(await button('查看参考').count(), 1);
  assert.equal(await visibleWarnings(), 1);
  await snap('05-stale-source');
  await button('查看参考').click();
  await button('重试预览').waitFor();
  assert.equal(await visibleWarnings(), 1);
  await snap('05-stale-template');
  await button('移除参考').click();
  assert.equal(await local.isChecked(), false);
  console.log('PASS blocked a stale external reference after changing one byte');
  await page.locator('#scan-quick-pages').fill('36');
  await button('快速扫描').click();
  await text(/快速扫描完成.*全部 36 页命中 18 页/);
  await snap('05-full-trial');
  await button('直接复核').click();
  await text('分段复核');
  await button('确认导出 18 份').waitFor();
  assert.equal(await page.locator('#scan-prefix').inputValue(), '发票');
  assert.equal(await folderButton.getAttribute('title'), out);
  await boxes.first().waitFor();
  await snap('06-long-review');
  console.log('PASS next document, 36-page partial and full trials, hit navigation, direct review and output defaults');
}

async function suite(app, start) {
  const checkFiles = checkOutput(app.out);
  const { page, source, choose, out, snap } = app;
  const { button, text, nav, picked } = controls(page);
  const sample = (name) => path.join(source, name);
  await text('本地引擎已就绪');
  assert.equal(await page.locator('#primary-navigation button').count(), 5);
  await button('收起导航栏').click();
  await button('展开导航栏').click();
  for (let i = 0; i < 3; i++) await button(/切换主题/).click();
  await snap('00-home');
  const presets = page.locator('.processing-presets:visible');
  await presets.locator('summary').click();
  await button('保存当前参数为方案').click();
  await presets.getByLabel('方案名称').fill('测试取消');
  await presets.getByRole('button', { name: '取消' }).click();
  await button('保存当前参数为方案').waitFor();
  assert.equal(await presets.getByLabel('方案名称').count(), 0);
  await presets.locator('summary').click();
  await choose(button('添加 PDF / 图片'), sample('04-blank-and-black.pdf'));
  await text(/共 4 页/);
  await button('选择第 2 页，双击放大预览').click();
  await button('旋转 90°').click();
  await text('原第 2 页 · 旋转 90°');
  await button('后移').click();
  await button('删除').click();
  await text(/共 3 页/);
  await button('撤销').click();
  await text(/共 4 页/);
  await button('重做').click();
  await text(/共 3 页/);
  for (let i = 0; i < 3; i++) await button('撤销').click();
  await button('查找空白页').click();
  await button('选中候选 1 页').click();
  await button('删除').click();
  await text(/共 3 页/);
  await snap('01-workbench');
  await choose(page.locator('.folder-picker:visible').first(), out);
  await page.getByText(out).first().waitFor({ state: 'attached' });
  await button(/导出 PDF · 3 页/).click();
  await text('处理完成');
  await checkFiles('整理结果', 1);
  await snap('02-exported');
  console.log('PASS theme, sidebar, workbench reorder, undo, redo, blank detection, selection and export');

  await nav('普通拆分');
  await choose(page.locator('.empty-drop-trigger:visible'), sample('01-front.pdf'));
  await text('01-front_part3.pdf'); // auto-preview after validation, without a manual click
  await page.locator('#split-prefix').fill('单据-');
  await text('单据-01-front_part3.pdf');
  await page.locator('#split-prefix').fill('');
  await text('01-front_part3.pdf');
  await page.getByText('01-front.pdf', { exact: true }).first().waitFor({ state: 'attached' });
  await choose(button('选择输出目录'), out);
  await picked('split-output', out);
  await button('预览拆分结果').click();
  await text('01-front_part3.pdf');
  await text('保存到 ' + out);
  await snap('03-plan');
  await button('开始拆分').click();
  await text(/拆分完成.*成功 1/);
  await checkFiles('01-front_part', 3);
  await button('打开输出文件夹').waitFor();
  await text(/共 3 份/);
  console.log('PASS auto-preview, prefix edits, split plan and all three real files');

  await nav('重命名');
  const note = sample('合同.txt');
  const renamed = sample('合同-测试.txt');
  fs.writeFileSync(note, '测试内容');
  await choose(page.locator('.empty-drop-trigger:visible'), note);
  await page.locator('.toast-item:visible').filter({ hasText: '已添加 1 个文件' }).first().waitFor();
  // Notifications stay at the top right and clear the file and rule toolbars.
  await page.waitForFunction(() => {
    const host = document.querySelector('.toast-host')?.getBoundingClientRect();
    return host && host.width > 0 && host.top <= 12 && host.right === innerWidth - 16;
  });
  for (const control of [button('反选'), page.getByRole('tab', { name: '自定义', exact: true })]) {
    assert.ok(await control.evaluate(node => {
      const box = node.getBoundingClientRect();
      return node.contains(document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2));
    }));
  }
  await page.getByPlaceholder('插入字符', { exact: true }).fill('-测试');
  await text('合同-测试.txt');
  await page.getByRole('tab', { name: '替换', exact: true }).click();
  await page.getByLabel('查找文字', { exact: true }).fill('测试');
  await page.getByLabel('替换后的文字', { exact: true }).fill('已改');
  await text('合同-已改.txt');
  await button('前移替换文字规则').click();
  await text('合同-测试.txt');
  assert.equal(await button('前移替换文字规则').isDisabled(), true);
  await button('后移替换文字规则').click();
  await text('合同-已改.txt');
  await button('后移插入字符规则').click();
  await text('合同-测试.txt');
  await snap('04-rename');
  await button('开始重命名').click();
  await onDisk(() => fs.existsSync(renamed) && !fs.existsSync(note), 'in-place rename');
  await button('撤销').click();
  await button('确认撤销').click();
  await onDisk(() => fs.existsSync(note) && !fs.existsSync(renamed), 'restore file');
  assert.equal(fs.readFileSync(note, 'utf8'), '测试内容');
  await button('反选').click();
  assert.equal(await page.locator('.rename-table tbody input:checked').count(), 0);
  await button('反选').click();
  await text('合同-测试.txt');
  console.log('PASS rename rule order, preview, in-place rename, confirmation, undo and invert selection');

  await scanFlow(app);
  await nav('任务中心');
  await button('刷新列表').click();
  await text(/保留最近 [1-9]/);
  await snap('07-tasks');
  await nav('设置');
  await button('刷新').click();
  await page.getByRole('tab', { name: '关于' }).click();
  await page.locator('.about-technical summary').click();
  await text(/PDFium 渲染页面/);
  assert.doesNotMatch(await page.locator('body').innerText(), /Python 引擎/);
  await snap('08-about');
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), true);
  assert.deepEqual(app.errors, []);
  await app.close();
  const reopened = await start();
  try {
    const next = controls(reopened.page);
    await next.nav('PDF 工作台');
    await next.text(/共 3 页/);
    await next.nav('扫描拆分');
    await next.text('分段复核');
    await next.button('确认导出 18 份').waitFor();
    await next.picked('scan-prefix', '发票');
    await reopened.snap('09-restored');
    assert.deepEqual(reopened.errors, []);
    console.log('PASS task center, settings and session restore after normal close');
    await next.nav('PDF 工作台');
    await next.button('清空').click();
    await next.button('确定').click();
    await reopened.choose(next.button('添加 PDF / 图片'), sample('06-chinese-scan.pdf'));
    await next.text(/共 1 页/);
    await next.button(/^离线 OCR/).click();
    await next.text(/语言数据已就绪/);
    const { page: restored } = reopened;
    await restored.getByRole('checkbox', { name: '同时导出完整文字 TXT' }).check();
    await restored.locator('#wb-filename').fill('验收识别');
    const presets = restored.locator('.processing-presets:visible').first();
    await presets.locator('summary').click();
    await next.button('保存当前参数为方案').click();
    await restored.getByRole('textbox', { name: '方案名称' }).fill('验收 OCR');
    await presets.getByRole('button', { name: '保存', exact: true }).click();
    await next.text(/方案已保存/);
    await restored.locator('#wb-filename').fill('临时');
    await presets.getByRole('button', { name: '应用', exact: true }).click();
    await next.text(/已应用方案/);
    assert.equal(await restored.locator('#wb-filename').inputValue(), '验收识别');
    await presets.getByRole('button', { name: '删除', exact: true }).click();
    await next.button('确定').click();
    await next.text(/保存常用参数/);
    // Restored directories require a new grant at the first export.
    await reopened.choose(next.button(/导出 PDF · 1 页/), out);
    await next.text('处理完成');
    await checkFiles('验收识别', 1);
    const txt = fs.readdirSync(out).find((file) => file.startsWith('验收识别') && file.endsWith('.txt'));
    assert.ok(txt, 'Missing OCR text');
    assert.match(fs.readFileSync(path.join(out, txt), 'utf8').replace(/\s/g, ''), /文件工具箱.*12345678/);
    await reopened.snap('10-ocr');
    assert.deepEqual(reopened.errors, []);
    console.log('PASS reset, Chinese OCR with PDF/TXT output, save, apply and remove preset');
  } catch (error) {
    console.error('Reopened window failed', error, 'Files', fs.readdirSync(out));
    await reopened.snap('restored-failure');
    console.error((await reopened.page.locator('body').innerText()).slice(-670));
    throw error;
  } finally {
    await reopened.close();
  }
}
run(process.env.FILEKIT_SCAN_ONLY === '1' ? scanFlow : suite, process.argv[2] && path.resolve(process.argv[2])).catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
