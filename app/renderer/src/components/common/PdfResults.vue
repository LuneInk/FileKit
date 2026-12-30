<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import type { PdfToolResult } from '../../../../shared/api-types';
import { formatBytes } from '../../pdf-workbench';
import { resultSummary, sizeComparison } from '../../pdf-results';
import AppSelect from './AppSelect.vue';
const props = defineProps<{ result: PdfToolResult; scan?: boolean }>();
const page = ref(1), textPage = ref(0), pending = ref(false), feedback = ref(''), failed = ref(false);
const summary = computed(() => resultSummary(props.result));
const comparison = computed(() => sizeComparison(props.result));
const pageCount = computed(() => Math.max(1, Math.ceil(props.result.output_files.length / 50)));
const files = computed(() => props.result.output_files.slice((page.value - 1) * 50, page.value * 50));
const ocrPage = computed(() => props.result.ocr_pages?.[textPage.value]);
const ocrPageOptions = computed(() =>
  (props.result.ocr_pages || []).map((entry, i) => ({
    label: `${basename(entry.output_file)} · 第 ${entry.page} 页`,
    value: i,
  })),
);
const firstOutput = computed(() => props.result.output_files[0] || '');
const directory = computed(() => firstOutput.value.slice(0, -basename(firstOutput.value).length));
const textFiles = computed(() => props.result.text_files || []);
const textFilePage = ref(1);
const visibleTextFiles = computed(() => textFiles.value.slice((textFilePage.value - 1) * 50, textFilePage.value * 50));
watch(() => props.result, () => { page.value = 1; textPage.value = 0; textFilePage.value = 1; feedback.value = ''; });
function basename(path: string) { return path.split(/[\\/]/).pop() || path; }
async function act(action: 'open' | 'reveal' | 'copy' | 'save', value: string) {
  if (pending.value) return;
  pending.value = true; feedback.value = ''; failed.value = false;
  try {
    const api = window.desktopAPI;
    if (!api) throw new Error('请在桌面程序中操作');
    if (action === 'open') { await api.openDocument(value); feedback.value = '已请求系统打开文件。'; }
    else if (action === 'reveal') { await api.revealDocument(value); feedback.value = '已在文件夹中定位。'; }
    else if (action === 'copy') { await api.copyText(value); feedback.value = '已复制。'; }
    else { const saved = await api.saveTextCopy(value); if (saved.saved) feedback.value = `完整 TXT 已导出至 ${saved.path}`; }
  } catch (caught) { failed.value = true; feedback.value = String(caught); }
  finally { pending.value = false; }
}
</script>
<template>
  <section class="pdf-results" :class="{ 'scan-results': scan }">
    <div v-if="!scan || !firstOutput" class="result-status" :data-kind="summary.kind"><strong>{{ summary.title }}</strong><span>{{ summary.message }}</span></div>
    <div v-if="scan && firstOutput" class="scan-destination">
      <div>
        <strong>{{ result.output_files.length }} 份 PDF · {{ formatBytes(result.bytes_after) }}</strong>
        <span :title="directory">{{ directory }}</span>
      </div>
      <button type="button" class="btn btn-outline" :disabled="pending" @click="act('reveal', firstOutput)">
        打开输出文件夹
      </button>
    </div>
    <div v-else-if="!scan" class="output-stats"><div><span>完整输出</span><strong>{{ result.output_files.length }} <small>个文件</small></strong></div><div><span>涉及来源体积</span><strong>{{ formatBytes(result.bytes_before) }}</strong></div><div><span>输出体积 · 不含 TXT</span><strong>{{ formatBytes(result.bytes_after) }}</strong></div></div>
    <p v-if="!scan && comparison" class="size-comparison">{{ comparison }}<small>相同来源的全部页面；具体效果取决于原文件</small></p>
    <p v-else-if="!scan" class="output-note">仅比较完整导出全部页面前后的文件大小。</p>
    <p v-for="(issue, i) in result.errors" :key="`error-${i}`" class="result-issue" role="alert">{{ issue }}</p>
    <p v-for="(warning, i) in result.warnings" :key="i" class="result-issue">{{ warning }}</p>
    <div v-if="feedback" :class="['action-feedback', { failed }]" :role="failed ? 'alert' : 'status'">{{ feedback }}</div>
    <p v-if="!scan" class="output-note">输出为新文件，同名自动编号。原文件保持不变。</p>
    <ol class="output-list" :start="(page - 1) * 50 + 1">
      <li v-for="file in files" :key="file">
        <span class="output-path" :title="file">{{ scan ? basename(file) : file }}</span>
        <div class="file-actions">
          <button class="btn" :disabled="pending" @click="act('open', file)">打开</button>
          <button class="btn" :disabled="pending" @click="act('reveal', file)">定位</button>
          <button class="btn" :disabled="pending" @click="act('copy', file)">复制路径</button>
        </div>
      </li>
    </ol>
    <nav v-if="pageCount > 1" class="result-pagination" aria-label="输出文件分页"><button class="btn" :disabled="page === 1" @click="page--">上一页</button><span>{{ page }} / {{ pageCount }} · 每页 50 个</span><button class="btn" :disabled="page === pageCount" @click="page++">下一页</button></nav>
    <details v-if="result.ocr_pages?.length || textFiles.length" class="ocr-text" open>
      <summary>识别文字 <span>共 {{ result.ocr_total_pages || 0 }} 页</span></summary>
      <p class="output-note">预览前 {{ result.ocr_preview_limit || 20 }} 页，每页最多 {{ result.ocr_preview_chars || 4000 }} 字。请复核识别内容。</p>
      <template v-if="ocrPage">
        <div class="text-controls"><AppSelect class="text-page-select" aria-label="文字预览页" min-width="0" :model-value="textPage" :options="ocrPageOptions" @update:model-value="textPage = Number($event)" /><button class="btn" :disabled="pending || !ocrPage.text" @click="act('copy', ocrPage.text)">复制当前预览</button></div>
        <p v-if="ocrPage.truncated" class="result-issue">本页预览已截断，仅显示前 {{ result.ocr_preview_chars || 4000 }} 字。</p>
        <pre>{{ ocrPage.text || '此页未识别到文字。' }}</pre>
      </template>
      <div v-if="textFiles.length" class="text-exports"><strong>完整文字 TXT · {{ textFiles.length }} 份</strong><div v-for="file in visibleTextFiles" :key="file" class="text-export"><span :title="file">{{ basename(file) }}</span><button class="btn" :disabled="pending" @click="act('open', file)">打开 TXT</button><button class="btn" :disabled="pending" @click="act('save', file)">导出完整 TXT</button></div><nav v-if="textFiles.length > 50" class="result-pagination"><button class="btn" :disabled="textFilePage === 1" @click="textFilePage--">上一页</button><span>{{ textFilePage }} / {{ Math.ceil(textFiles.length / 50) }}</span><button class="btn" :disabled="textFilePage * 50 >= textFiles.length" @click="textFilePage++">下一页</button></nav></div>
      <p v-else class="output-note">本次未生成完整 TXT。开启“同时导出完整文字 TXT”后重新输出。</p>
    </details>
  </section>
</template>
<style scoped>
.pdf-results { font-size: 12px; min-width: 0; }
.result-status { display: grid; gap: 4px; margin-bottom: 14px; line-height: 1.55; }
.result-status strong { font-size: 16px; color: var(--color-gray-900); }
.result-status span, .output-note { color: var(--color-text-secondary); }
.result-status[data-kind=partial] strong, .result-status[data-kind=error] strong, .result-status[data-kind=cancelled] strong { color: var(--color-warning-text); }
.output-stats { display: grid; grid-template-columns: repeat(3, minmax(0,1fr)); gap: 10px; }
.output-stats>div { border: 1px solid var(--color-border); border-radius: var(--radius); padding: 11px 12px; background: var(--color-surface-subtle); }
.output-stats span { display: block; font-size: 11px; color: var(--color-text-secondary); margin-bottom: 6px; }
.output-stats strong { font-size: 16px; color: var(--color-gray-900); font-variant-numeric: tabular-nums; }
.output-stats small { font-size: 11px; font-weight: 400; color: var(--color-text-secondary); }
.size-comparison { font-size: 14px; font-weight: 600; color: var(--color-primary-dark); margin: 14px 0; }
.size-comparison small { display: block; font-size: 11px; font-weight: 400; margin-top: 4px; color: var(--color-text-secondary); }
.output-note { font-size: 11px; line-height: 1.65; margin: 6px 0; }
.result-issue, .action-feedback { padding: 8px 10px; background: var(--color-info-surface); color: var(--color-info-text); border: 1px solid var(--color-info-border); border-radius: var(--radius); line-height: 1.6; overflow-wrap: anywhere; white-space: pre-wrap; margin: 8px 0; }
.result-issue, .action-feedback.failed { color: var(--color-warning-text); background: var(--color-warning-surface); border-color: var(--color-warning-border); }
.output-list { padding-left: 22px; margin: 10px 0; }
.output-list li { padding: 10px 0; border-bottom: 1px solid var(--color-border); }
.output-path { display: block; overflow-wrap: anywhere; line-height: 1.6; color: var(--color-gray-800); user-select: text; }
.file-actions { display: flex; gap: 6px; margin-top: 7px; }
.btn { font-size: 12px; padding: 4px 9px; }
.scan-destination {
  display: flex;
  gap: 18px;
  align-items: center;
  justify-content: space-between;
  border: 1px solid var(--color-border);
  background: var(--color-surface-subtle);
  padding: 15px 16px;
  border-radius: var(--radius);
}
.scan-destination > div { min-width: 0; }
.scan-destination strong { color: var(--color-gray-900); font-size: 15px; }
.scan-destination span {
  display: block;
  margin-top: 4px;
  color: var(--color-text-secondary);
  font-size: var(--font-sm);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  user-select: text;
}
.scan-destination .btn { flex-shrink: 0; padding: 7px 12px; }
.scan-results .output-list { padding: 0; }
.scan-results .output-list li { display: flex; align-items: center; gap: 12px; padding: 12px 10px; }
.scan-results .output-path { flex: 1; font-size: var(--font-sm); font-weight: 500; }
.scan-results .file-actions { margin-top: 0; }
.result-pagination { display: flex; align-items: center; justify-content: center; gap: 10px; font-size: 12px; margin: 12px 0; }
.ocr-text { border-top: 1px solid var(--color-border); margin-top: 18px; padding-top: 14px; }
.ocr-text summary { list-style: none; display: flex; align-items: center; gap: 8px; font-weight: 600; cursor: pointer; color: var(--color-gray-900); user-select: none; }
.ocr-text summary::-webkit-details-marker { display: none; }
.ocr-text summary::before { content: ""; width: 6px; height: 6px; flex-shrink: 0; border-right: 1.6px solid var(--color-gray-500); border-bottom: 1.6px solid var(--color-gray-500); transform: translateX(-1px) rotate(-45deg); transition: transform var(--transition-fast), border-color var(--transition-fast); }
.ocr-text[open] > summary::before { transform: translateY(-1px) rotate(45deg); }
.ocr-text summary:hover::before { border-color: var(--color-primary); }
.ocr-text summary span { margin-left: auto; font-weight: 400; color: var(--color-text-secondary); }
.text-controls { display: flex; align-items: center; gap: 8px; margin: 8px 0; }
.text-page-select { flex: 1; min-width: 0; }
pre { white-space: pre-wrap; overflow-wrap: anywhere; max-height: 320px; overflow: auto; user-select: text; padding: 12px; background: var(--color-surface-2); border: 1px solid var(--color-border); border-radius: var(--radius); line-height: 1.75; color: var(--color-gray-800); margin: 8px 0; }
.text-exports { display: grid; gap: 8px; margin-top: 10px; }
.text-exports>strong { font-size: 12px; color: var(--color-gray-800); }
.text-export { display: flex; align-items: center; gap: 7px; flex-wrap: wrap; }
.text-export>span { flex: 1; min-width: 100px; overflow-wrap: anywhere; }
</style>
