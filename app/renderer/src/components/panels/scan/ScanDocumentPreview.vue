<script setup lang="ts">
import { onBeforeUnmount, ref, watch } from "vue";
import type { ScanMarkerHit } from "../../../env";
import { usePdfTools } from "../../../composables/usePdfTools";
import { formatEngineError } from "../../../utils";
import AppIcon from "../../common/AppIcon.vue";
import ScanHitOverlay from "./ScanHitOverlay.vue";
import { modeNames } from "./scan-options";

const props = defineProps<{
  path: string;
  signature: string;
  page: number;
  active: boolean;
  hits: ScanMarkerHit[];
  partial?: boolean;
}>();
const task = usePdfTools();
const image = ref("");
const ratio = ref(0);
const error = ref("");
const enlarged = ref(false);
const stage = ref<HTMLElement | null>(null);

// Keep only one outstanding raster request and the most recent requested page.
// Rapid page navigation should not fill the engine queue with unused previews.
let timer: ReturnType<typeof setTimeout> | undefined;
let version = 0, loading = false, disposed = false;
let displayedKey = "";
const key = () => JSON.stringify([props.path, props.signature, props.page]);
function schedule() {
  version++;
  clearTimeout(timer);
  if (task.busy.value) void task.cancel();
  if (!props.active) return;
  if (image.value && displayedKey === key()) return;
  image.value = "";
  error.value = "";
  enlarged.value = false;
  ratio.value = 0;
  if (!loading) timer = setTimeout(load, 100);
}
async function load() {
  if (!props.active || disposed || loading || !props.path) return;
  const current = version;
  loading = true;
  try {
    const result = await task.run("thumbnails", [props.path], {
      pages: [{ source: 0, index: props.page - 1 }],
      signatures: props.signature ? [props.signature] : undefined,
      thumbnail_size: 1100,
    });
    if (disposed || current !== version) return;
    if (!result.thumbnails?.[0]?.data_url) throw new Error(result.errors?.[0] || "无法预览此页");
    displayedKey = key();
    image.value = result.thumbnails[0].data_url;
  } catch (cause) {
    if (current === version && !disposed) error.value = formatEngineError(cause);
  } finally {
    loading = false;
    if (!disposed && props.active && version !== current) timer = setTimeout(load, 50);
  }
}
function setRatio(event: Event) {
  const node = event.target as HTMLImageElement;
  if (node.naturalWidth && node.naturalHeight) ratio.value = node.naturalWidth / node.naturalHeight;
}
function zoom() {
  enlarged.value = !enlarged.value;
  if (stage.value) stage.value.scrollTop = stage.value.scrollLeft = 0;
}
watch(() => [props.path, props.signature, props.page, props.active], schedule, { immediate: true });
onBeforeUnmount(() => {
  disposed = true;
  clearTimeout(timer);
});
</script>

<template>
  <div class="source-preview">
    <div ref="stage" class="sheet-viewport">
      <div v-if="error" class="preview-problem" role="status">
        <span>{{ error }}</span>
        <button class="btn btn-sm" @click="schedule">重试预览</button>
      </div>
      <div v-else-if="image" :key="displayedKey" class="sheet"
        :class="{ enlarged }" :style="{ '--ratio': ratio || 0.707, visibility: ratio ? 'visible' : 'hidden' }"
        @dblclick="zoom">
        <img draggable="false" :src="image" :alt="`源文件第 ${page} 页`"
          @load="setRatio" @error="image = ''; error = '当前页预览加载失败'" />
        <ScanHitOverlay :hits="hits" enlarged />
      </div>
      <span v-else class="loading-label" role="status">正在载入第 {{ page }} 页…</span>
    </div>
    <div v-if="hits.length" class="hit-label" :class="{ partial }">
      <AppIcon :name="partial ? 'info' : 'check'" :size="13" />
      {{ partial ? '仅发现' : '' }}{{ hits.map(hit => modeNames[hit.kind]).join(" + ") }}
    </div>
    <button v-if="image && ratio" type="button" class="btn btn-sm zoom" :aria-pressed="enlarged" @click="zoom">
      <AppIcon name="zoom-in" :size="13" />{{ enlarged ? '适应窗口' : '放大' }}
    </button>
  </div>
</template>

<style scoped>
.source-preview {
  flex: 1;
  min-height: 0;
  position: relative;
  display: flex;
  border-radius: var(--radius);
  background: var(--color-media-well);
  overflow: hidden;
}
.sheet-viewport {
  flex: 1;
  display: flex;
  min-width: 0;
  padding: 14px;
  overflow: auto;
  container-type: size;
  overscroll-behavior: contain;
}
.sheet {
  position: relative;
  flex: none;
  margin: auto;
  width: min(100cqw, calc(100cqh * var(--ratio)));
  aspect-ratio: var(--ratio);
  cursor: zoom-in;
  box-shadow: 0 1px 6px rgb(15 23 42 / 18%);
}
.sheet.enlarged {
  width: min(180cqw, calc(210cqh * var(--ratio)));
  cursor: zoom-out;
}
.sheet img { display: block; width: 100%; height: 100%; user-select: none; }
.hit-label, .zoom {
  position: absolute;
  display: inline-flex;
  align-items: center;
  gap: 4px;
  right: 9px;
  box-shadow: var(--shadow-sm);
}
.hit-label {
  top: 9px;
  max-width: calc(100% - 18px);
  padding: 4px 7px;
  font-size: var(--font-sm);
  font-weight: 600;
  color: var(--color-success-text);
  background: var(--color-success-surface);
  border: 1px solid var(--color-success-border);
  border-radius: var(--radius-sm);
  pointer-events: none;
}
.zoom { bottom: 9px; background: var(--glass-float-bg); backdrop-filter: blur(12px); }
.hit-label.partial { color: var(--color-warning-text); background: var(--color-warning-surface); border-color: var(--color-warning-border); }
.loading-label, .preview-problem { margin: auto; color: var(--color-text-secondary); font-size: var(--font-sm); }
.preview-problem { display: grid; justify-items: center; text-align: center; gap: 10px; overflow-wrap: anywhere; }
</style>
