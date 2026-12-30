<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from "vue";
import type { OcrStatus, PdfToolResult } from "../../../../shared/api-types";
import { useAppDialog } from "../../composables/useAppDialog";
import { usePdfTools } from "../../composables/usePdfTools";
import AppIcon from "../common/AppIcon.vue";

const props = defineProps<{
  pdfPath: string;
  signature: string;
  segments: number[][];
  excludedPages: number[];
  wholeDocument: boolean;
  prefix: string;
  outputDir: string;
  outputNeedsSelection?: boolean;
  unavailable?: boolean;
  compression: "none" | "lossless";
  ocr: boolean;
  ocrSupport?: Pick<OcrStatus, "available" | "message">;
}>();

const emit = defineEmits<{
  busy: [value: boolean];
  complete: [result: PdfToolResult];
  outputSelected: [path: string];
  "update:compression": [value: "none" | "lossless"];
  "update:ocr": [value: boolean];
  "update:prefix": [value: string];
}>();

const task = usePdfTools();
const { state, cancellable } = task;
const dialog = useAppDialog();
const pending = ref(false);
const error = ref("");
const busy = computed(() => pending.value || task.busy.value);
const noOcr = computed(() => props.ocrSupport?.available === false);
const ready = computed(() =>
  props.segments.length > 0 && props.signature && !props.unavailable && !(noOcr.value && props.ocr),
);
const directoryLabel = computed(() => props.outputNeedsSelection ? "重新选择输出目录" : props.outputDir || "选择输出目录");
let disposed = false;
onBeforeUnmount(() => { disposed = true; });
watch(busy, value => emit("busy", value), { flush: "sync" });
watch(() => [props.segments, props.ocr, props.compression, props.outputDir], () => { error.value = ""; });

async function selectDirectory() {
  if (!window.desktopAPI?.openDirectoryDialog) throw new Error("无法选择输出目录，请重新打开程序。");
  const path = await window.desktopAPI.openDirectoryDialog({ title: "选择复核结果输出文件夹" });
  if (path && !disposed) emit("outputSelected", path);
  return path;
}

// Lock before opening either dialog. The worker's busy flag is only set after submission.
async function submit(pickOnly = false) {
  if (busy.value || (!pickOnly && !ready.value)) return;
  const { segments, pdfPath, signature } = props;
  pending.value = true;
  error.value = "";
  try {
    if (pickOnly) {
      await selectDirectory();
      return;
    }
    if (props.wholeDocument && !await dialog.confirm({
      title: "没有分隔标记",
      message: "本次会将全部页面另存为一份 PDF。也可以返回复核，先给需要拆分的页面添加标记。",
      confirmText: "整份另存",
      cancelText: "继续复核",
    })) return;
    if (disposed) return;
    const directory = !props.outputDir || props.outputNeedsSelection ? await selectDirectory() : props.outputDir;
    if (!directory || disposed) return;
    if (!ready.value || segments !== props.segments || pdfPath !== props.pdfPath || signature !== props.signature) {
      error.value = "复核内容已变化，请重新确认后导出。";
      return;
    }
    const result = await task.run("segments", [pdfPath], {
      signatures: [signature],
      segments,
      excluded_pages: props.excludedPages,
      output_dir: directory,
      filename: props.prefix || "扫描拆分",
      compression: props.compression,
      ocr: props.ocr,
      language: "chi_sim+eng",
      dpi: 200,
    });
    if (disposed) return;
    if (!Array.isArray(result.output_files) || !Array.isArray(result.errors)) {
      throw new Error("未收到完整的导出结果，请在任务中心核对输出文件。");
    }
    if (!result.cancelled && !result.errors.length && result.output_files.length !== segments.length) {
      emit("complete", {
        ...result,
        errors: [`预计导出 ${segments.length} 份，实际返回 ${result.output_files.length} 份，请核对输出目录。`],
      });
      return;
    }
    emit("complete", result);
  } catch (reason) {
    error.value = reason instanceof Error ? reason.message : String(reason);
  } finally {
    pending.value = false;
  }
}
</script>

<template>
  <footer class="review-export">
    <p v-if="noOcr" class="review-notice" role="status">
      {{ ocrSupport?.message || "当前无法使用离线 OCR。" }}
      {{ ocr ? "请取消勾选 OCR 后导出普通 PDF。" : "仍可导出普通 PDF。" }}
    </p>
    <p v-if="error" class="review-notice" role="alert">{{ error }}</p>
    <div class="export-controls">
      <label class="file-prefix" for="scan-prefix">
        命名前缀
        <input
          id="scan-prefix"
          class="input"
          :value="prefix"
          :disabled="busy"
          maxlength="100"
          placeholder="扫描拆分"
          @input="emit('update:prefix', ($event.target as HTMLInputElement).value)"
        />
      </label>
      <button
        type="button"
        class="btn btn-sm btn-ghost export-path"
        :disabled="busy"
        :title="outputDir || '选择输出目录'"
        aria-label="选择复核结果输出文件夹"
        @click="submit(true)"
      >
        <AppIcon name="folder" :size="16" />
        <span>{{ directoryLabel }}</span>
        <AppIcon name="chevron-right" :size="13" />
      </button>
      <label class="checkbox">
        <input
          type="checkbox"
          :checked="compression === 'lossless'"
          :disabled="busy"
          @change="emit('update:compression', ($event.target as HTMLInputElement).checked ? 'lossless' : 'none')"
        />
        结构优化
      </label>
      <label class="checkbox" :title="noOcr ? ocrSupport?.message : '在扫描件中加入可搜索的中英文文字层'">
        <input
          type="checkbox"
          :checked="ocr"
          :disabled="busy || (noOcr && !ocr)"
          @change="emit('update:ocr', ($event.target as HTMLInputElement).checked)"
        />
        中英文离线 OCR
      </label>
      <button v-if="cancellable" class="btn" @click="task.cancel">取消输出</button>
      <button v-else class="btn btn-primary" :disabled="busy || !ready" @click="submit()">
        {{ pending ? "准备导出…" : wholeDocument ? "整份另存" : `确认导出 ${segments.length} 份` }}
      </button>
    </div>
    <p v-if="cancellable" role="status">
      {{ state.phase || "正在提交" }}<template v-if="state.total"> · {{ state.current }} / {{ state.total }}</template>
      <template v-if="ocr"> · 当前页识别完成后响应取消</template>
    </p>
  </footer>
</template>

<style scoped>
.review-export {
  border-top: 1px solid var(--color-border);
  padding-top: 10px;
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  gap: 8px;
  min-width: 0;
  font-size: 12px;
  color: var(--color-text-secondary);
}
.export-controls {
  display: flex;
  min-width: 0;
  align-items: center;
  gap: 14px;
  flex-wrap: wrap;
}
.export-path {
  min-width: 120px;
  overflow: hidden;
  flex: 1;
  justify-content: flex-start;
  color: var(--color-text-secondary);
}
.file-prefix {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  white-space: nowrap;
}
.file-prefix input { width: clamp(112px, 13vw, 184px); min-width: 0; height: 32px; }
.export-path:enabled { color: var(--color-primary); border-color: var(--color-border); }
.export-path span {
  flex: 1;
  text-align: left;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
p {
  margin: 0;
  overflow-wrap: anywhere;
  max-height: 60px;
  overflow: auto;
}
.review-notice {
  color: var(--color-warning-text);
  user-select: text;
}
</style>
