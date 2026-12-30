<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onActivated, onDeactivated, ref, shallowRef, watch } from "vue";
import type { PdfSource } from "../../../../shared/api-types";
import type { WorkPage } from "../../pdf-workbench";
import { usePdfTools } from "../../composables/usePdfTools";
import { pinLeavingItem, clearPinnedItem } from "../../motion";
import { previewRequest, ThumbnailCache } from "../../pdf-preview";
import AppIcon from "./AppIcon.vue";

const props = withDefaults(
  defineProps<{
    sources: PdfSource[];
    pages: WorkPage[];
    allPages?: WorkPage[];
    selected?: string[];
    badges?: Record<string, string>;
    disabled?: boolean;
    selectable?: boolean;
    movable?: boolean;
    rotatable?: boolean;
    jumpPage?: number;
    jumpToken?: number;
    unavailableSources?: number[];
  }>(),
  { selectable: true, rotatable: false },
);

const emit = defineEmits<{
  select: [uid: string, range: boolean];
  move: [dragged: string, before: string];
  "rotate-page": [uid: string];
}>();

const batch = ref(1);
const pageSize = ref(12);
const pageSizeOptions = [12, 24, 48];
const totalBatches = computed(() => Math.max(1, Math.ceil(props.pages.length / pageSize.value)));
const visible = computed(() => props.pages.slice((batch.value - 1) * pageSize.value, batch.value * pageSize.value));
const unavailable = computed(() => new Set(props.unavailableSources || []));
const globalPositions = computed(() => new Map((props.allPages || props.pages).map((page, index) => [page.uid, index + 1])));
const thumbnails = shallowRef<Record<string, string>>({});
const cache = new ThumbnailCache();
const loadError = ref("");
const loading = ref(false);
const previewTask = usePdfTools();
const detailTask = usePdfTools();
const previewDialog = ref<HTMLDialogElement | null>(null);
const detailUid = ref<string | null>(null);
const detailImage = ref("");
const detailError = ref("");
let generation = 0, disposed = false, active = true;
let detailGeneration = 0;
let detailLoading = false, detailCancellationSent = false;
let unsubscribeEngineStatus: (() => void) | null = null;
const dragUid = ref("");
const dragOverUid = ref("");

const key = (page: WorkPage) => `${props.sources[page.source]?.path}:${props.sources[page.source]?.signature}:${page.index}`;

const detailIndex = computed(() => (detailUid.value ? props.pages.findIndex((page) => page.uid === detailUid.value) : -1));
const detail = computed<WorkPage | null>(() => (detailIndex.value >= 0 ? props.pages[detailIndex.value] : null));
const canPrevDetail = computed(() => detailIndex.value > 0);
const canNextDetail = computed(() => detailIndex.value >= 0 && detailIndex.value < props.pages.length - 1);

function setPageSize(nextSize: number) {
  if (pageSize.value === nextSize) return;
  const firstShownIndex = (batch.value - 1) * pageSize.value;
  pageSize.value = nextSize;
  batch.value = Math.max(1, Math.min(totalBatches.value, Math.floor(firstShownIndex / nextSize) + 1));
}

watch(totalBatches, (count) => {
  batch.value = Math.min(batch.value, count);
});
watch(
  () => [props.jumpPage, props.jumpToken],
  () => {
    if (props.jumpPage) {
      batch.value = Math.max(1, Math.min(totalBatches.value, Math.ceil(props.jumpPage / pageSize.value)));
    }
  },
  { immediate: true },
);
watch(
  () => visible.value.map((page) => `${key(page)}:${unavailable.value.has(page.source)}`).join("|"),
  () => {
    if (previewTask.busy.value) void previewTask.cancel();
    generation++;
    void load();
  },
  { immediate: true },
);

function disarmEngineRetry() {
  unsubscribeEngineStatus?.();
  unsubscribeEngineStatus = null;
}

function armEngineRetry() {
  if (unsubscribeEngineStatus || disposed || !active) return;
  unsubscribeEngineStatus = window.engine?.onNotification?.(({ method, params }) => {
    if (!disposed && active && method === "engine.status" && params?.status === "ready" && loadError.value && !loading.value) {
      disarmEngineRetry();
      void load();
    }
  }) ?? null;
}

async function load() {
  if (loading.value || disposed || !active) return;
  const version = generation;
  disarmEngineRetry();
  loadError.value = "";
  const shown: Record<string, string> = {};
  visible.value.forEach((page) => {
    const value = cache.get(key(page));
    if (value) shown[key(page)] = value;
  });
  thumbnails.value = shown;
  const missing = visible.value.filter((page) => !shown[key(page)] && !unavailable.value.has(page.source));
  if (!missing.length || !props.sources.length) return;
  loading.value = true;
  const CHUNK_SIZE = 24;
  try {
    const next = { ...shown };
    for (let offset = 0; offset < missing.length; offset += CHUNK_SIZE) {
      if (disposed || !active || version !== generation) return;
      const chunk = missing.slice(offset, offset + CHUNK_SIZE);
      const keys = chunk.map(key);
      const request = previewRequest(props.sources, chunk);
      const result = await previewTask.run("thumbnails", request.files, request.options);
      if (disposed || !active || version !== generation) return;
      if (result.cancelled) return;
      result.thumbnails?.forEach((item, i) => {
        cache.set(keys[i], item.data_url);
        next[keys[i]] = item.data_url;
      });
      thumbnails.value = { ...next };
    }
  } catch (error) {
    if (!disposed && version === generation) {
      loadError.value = String(error);
      armEngineRetry();
    }
  } finally {
    loading.value = false;
    if (!disposed && active && version !== generation) void load();
  }
}

function cancelDetail() {
  if (!detailTask.busy.value || detailCancellationSent) return;
  detailCancellationSent = true;
  void detailTask.cancel();
}

// Cancellation is asynchronous. Keep at most one running request and one
// latest page, so rapid arrows cannot race a still-busy preview task.
async function loadDetailPage(page: WorkPage) {
  if (disposed || !active) return;
  const version = ++detailGeneration;
  detailUid.value = page.uid;
  detailImage.value = "";
  detailError.value = "";
  if (detailLoading) {
    cancelDetail();
    return;
  }
  if (unavailable.value.has(page.source)) {
    detailError.value = "来源不可用，请先重新定位该文件。";
    return;
  }
  detailLoading = true;
  try {
    const request = previewRequest(props.sources, [page]);
    const result = await detailTask.run("thumbnails", request.files, { ...request.options, thumbnail_size: 1400 });
    if (disposed || version !== detailGeneration || detailUid.value !== page.uid) return;
    const url = result.thumbnails?.[0]?.data_url;
    if (!url) throw new Error(result.errors?.[0] || (result.cancelled ? "预览已取消" : "未生成当前页预览"));
    detailImage.value = url;
  } catch (error) {
    if (!disposed && version === detailGeneration) detailError.value = error instanceof Error ? error.message : String(error);
  } finally {
    detailLoading = false;
    detailCancellationSent = false;
    if (!disposed && active && version !== detailGeneration && detail.value) void loadDetailPage(detail.value);
  }
}

async function enlarge(page: WorkPage) {
  if (unavailable.value.has(page.source) || (previewDialog.value?.open && detailUid.value === page.uid)) return;
  detailUid.value = page.uid;
  await nextTick();
  if (disposed || !active || detailUid.value !== page.uid || !detail.value) return;
  if (previewDialog.value && !previewDialog.value.open) {
    previewDialog.value.showModal?.();
  }
  await loadDetailPage(page);
}

function stepDetail(delta: -1 | 1) {
  const nextIndex = detailIndex.value + delta;
  if (nextIndex < 0 || nextIndex >= props.pages.length) return;
  const target = props.pages[nextIndex];
  const targetBatch = Math.floor(nextIndex / pageSize.value) + 1;
  if (targetBatch !== batch.value) batch.value = targetBatch;
  void loadDetailPage(target);
}

function rotateDetail() {
  if (!props.rotatable || props.disabled || !detail.value || unavailable.value.has(detail.value.source)) return;
  emit("rotate-page", detail.value.uid);
}

function onDialogKeydown(event: KeyboardEvent) {
  if (!detail.value) return;
  if (event.key === "ArrowLeft") {
    event.preventDefault();
    stepDetail(-1);
  } else if (event.key === "ArrowRight") {
    event.preventDefault();
    stepDetail(1);
  } else if ((event.key === "r" || event.key === "R") && !event.ctrlKey && !event.metaKey && !event.altKey) {
    if (props.rotatable && !props.disabled) {
      event.preventDefault();
      rotateDetail();
    }
  }
}

function onThumbnailClick(event: MouseEvent, page: WorkPage) {
  if (props.selectable !== false) {
    if (!props.disabled) emit("select", page.uid, event.shiftKey);
    return;
  }
  void enlarge(page);
}

function closePreview() {
  detailGeneration++;
  previewDialog.value?.close?.();
  detailUid.value = null;
  detailImage.value = "";
  detailError.value = "";
  cancelDetail();
}

watch(
  [detailUid, () => detail.value && key(detail.value), () => detail.value && unavailable.value.has(detail.value.source)],
  ([uid, sourceKey, missing], [previousUid, previousKey]) => {
    if (!uid) return;
    if (!detail.value || missing) closePreview();
    else if (uid === previousUid && sourceKey !== previousKey) void loadDetailPage(detail.value);
  },
);

function startDrag(event: DragEvent, page: WorkPage) {
  if (!props.movable || props.disabled) {
    event.preventDefault();
    return;
  }
  dragUid.value = page.uid;
  event.dataTransfer?.setData("text/plain", page.uid);
  if (event.dataTransfer) event.dataTransfer.effectAllowed = "move";
}
function endDrag() {
  dragUid.value = "";
  dragOverUid.value = "";
}
function drop(event: DragEvent, before: string) {
  if (!dragUid.value) return;
  event.preventDefault();
  event.stopPropagation();
  if (props.movable && !props.disabled) emit("move", dragUid.value, before);
  endDrag();
}

onActivated(() => {
  active = true;
  void load();
});
onDeactivated(() => {
  active = false;
  generation++;
  disarmEngineRetry();
  closePreview();
  if (previewTask.busy.value) void previewTask.cancel();
});
onBeforeUnmount(() => {
  disposed = true;
  disarmEngineRetry();
  cache.clear();
});
</script>

<template>
  <div class="pdf-page-workspace">
    <div class="page-pagination">
      <span class="pagination-summary">
        <slot name="summary" :loading="loading" :count="pages.length">
          共 {{ pages.length }} 页
          <small v-if="loading">· 生成预览中…</small>
          <small v-else-if="selectable !== false" class="hint-inline">· 单击选择，双击或点右上角放大</small>
        </slot>
      </span>
      <div class="pagination-controls">
        <div class="density-picker" role="group" aria-label="每组显示页数">
          <button
            v-for="size in pageSizeOptions"
            :key="size"
            type="button"
            class="density-btn"
            :class="{ active: pageSize === size }"
            :aria-pressed="pageSize === size"
            @click="setPageSize(size)"
          >
            {{ size }}
          </button>
        </div>
        <button class="btn" :disabled="batch <= 1" aria-label="上一组页面" @click="batch--">←</button>
        <label>
          第
          <input
            v-model.number="batch"
            type="number"
            min="1"
            :max="totalBatches"
            aria-label="页面组"
            @change="batch = Math.max(1, Math.min(totalBatches, Number(batch) || 1))"
          />
          / {{ totalBatches }} 组
        </label>
        <button class="btn" :disabled="batch >= totalBatches" aria-label="下一组页面" @click="batch++">→</button>
      </div>
    </div>

    <p v-if="loadError" class="grid-error" role="alert">
      {{ loadError }} <button class="btn btn-sm" @click="load">重试预览</button>
    </p>

    <TransitionGroup
      name="page-sort"
      tag="div"
      class="page-grid"
      appear
      @before-leave="pinLeavingItem"
      @before-enter="clearPinnedItem"
      @leave-cancelled="clearPinnedItem"
    >
      <article
        v-for="page in visible"
        :key="page.uid"
        class="page-card"
        :class="{
          selected: selected?.includes(page.uid),
          marked: badges?.[page.uid],
          dragging: dragUid === page.uid,
          'drop-target': dragOverUid === page.uid,
        }"
        :draggable="Boolean(movable && !disabled)"
        @dragstart="startDrag($event, page)"
        @dragover.prevent="dragOverUid = dragUid && dragUid !== page.uid ? page.uid : ''"
        @dragleave="dragOverUid = dragOverUid === page.uid ? '' : dragOverUid"
        @drop="drop($event, page.uid)"
        @dragend="endDrag"
      >
        <div class="page-top">
          <label v-if="selectable !== false">
            <input
              type="checkbox"
              :checked="selected?.includes(page.uid)"
              :disabled="disabled"
              :aria-label="`选择第 ${globalPositions.get(page.uid)} 页`"
              @click="emit('select', page.uid, $event.shiftKey)"
            />
            <span class="page-num">{{ globalPositions.get(page.uid) }}</span>
          </label>
          <span v-else class="page-num">第 {{ page.index + 1 }} 页</span>
          <span v-if="badges?.[page.uid]" class="page-badge">{{ badges[page.uid] }}</span>
        </div>

        <div class="thumbnail-frame">
          <button
            type="button"
            class="thumbnail"
            :class="{ 'is-selectable': selectable !== false, 'has-overlay': !!$slots.overlay }"
            :disabled="selectable === false && unavailable.has(page.source)"
            :aria-label="selectable !== false ? `选择第 ${globalPositions.get(page.uid)} 页，双击放大预览` : `放大预览第 ${page.index + 1} 页`"
            @click="onThumbnailClick($event, page)"
            @dblclick.stop="enlarge(page)"
          >
            <span v-if="thumbnails[key(page)] && !unavailable.has(page.source)" class="page-image">
              <img
                :src="thumbnails[key(page)]"
                :style="{ transform: `rotate(${page.rotation}deg)` }"
                alt=""
              />
              <slot name="overlay" :page="page" :enlarged="false" />
            </span>
            <span v-else class="placeholder">
              {{ unavailable.has(page.source) ? "来源不可用 · 请重新定位" : loadError ? "预览失败" : "加载预览…" }}
            </span>
          </button>
          <button
            v-if="!unavailable.has(page.source)"
            type="button"
            class="zoom-trigger"
            :aria-label="`放大预览第 ${page.index + 1} 页`"
            title="放大预览"
            @click.stop="enlarge(page)"
          >
            <AppIcon name="zoom-in" :size="14" />
          </button>
        </div>

        <slot name="caption" :page="page">
          <div class="page-caption">
            <span :title="sources[page.source]?.name">{{ sources[page.source]?.name }}</span>
            <small>原第 {{ page.index + 1 }} 页<span v-if="page.rotation"> · 旋转 {{ page.rotation }}°</span></small>
          </div>
        </slot>
        <slot name="action" :page="page" />
      </article>
    </TransitionGroup>

    <dialog
      ref="previewDialog"
      class="page-preview-dialog"
      @cancel.prevent="closePreview"
      @click="$event.target === previewDialog && closePreview()"
      @keydown="onDialogKeydown"
    >
      <header class="lightbox-header">
        <div class="lightbox-title">
          <strong>{{ detail ? sources[detail.source]?.name : "" }}</strong>
          <span v-if="detail" class="lightbox-meta">
            第 {{ detailIndex + 1 }} / {{ pages.length }} 页 · 原第 {{ detail.index + 1 }} 页
            <template v-if="detail.rotation"> · 旋转 {{ detail.rotation }}°</template>
          </span>
        </div>
        <div class="lightbox-actions">
          <div class="lightbox-nav" role="group" aria-label="翻页预览">
            <button
              type="button"
              class="btn btn-sm"
              :disabled="!canPrevDetail"
              aria-label="上一页"
              title="上一页 (←)"
              @click="stepDetail(-1)"
            >
              <AppIcon name="chevron-left" :size="15" />
            </button>
            <button
              type="button"
              class="btn btn-sm"
              :disabled="!canNextDetail"
              aria-label="下一页"
              title="下一页 (→)"
              @click="stepDetail(1)"
            >
              <AppIcon name="chevron-right" :size="15" />
            </button>
          </div>
          <button
            v-if="rotatable && detail"
            type="button"
            class="btn btn-sm"
            :disabled="disabled || unavailable.has(detail.source)"
            title="旋转 90° (R)"
            @click="rotateDetail"
          >
            <AppIcon name="rotate-cw" :size="14" />
            旋转
          </button>
          <slot v-if="detail" name="dialog-action" :page="detail" />
          <button type="button" class="btn btn-sm" @click="closePreview">关闭</button>
        </div>
      </header>
      <div class="large-page" :class="{ 'has-overlay': !!$slots.overlay }">
        <span v-if="detailImage && detail" class="page-image">
          <img
            :src="detailImage"
            :style="{ transform: `rotate(${detail.rotation}deg)` }"
            alt="页面预览"
          />
          <slot name="overlay" :page="detail" :enlarged="true" />
        </span>
        <p v-else role="status">
          {{ detailError || "正在生成高清预览…" }}
          <button v-if="detailError && detail" type="button" class="btn btn-sm" @click="loadDetailPage(detail)">重试预览</button>
        </p>
      </div>
    </dialog>
  </div>
</template>

<style scoped>
.pdf-page-workspace {
  min-width: 0;
}
.page-pagination {
  display: flex;
  align-items: center;
  justify-content: space-between;
  flex-wrap: wrap;
  padding: 0 0 12px;
  font-size: 12px;
  color: var(--color-text-secondary);
  gap: 10px;
}
.pagination-summary {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  flex-wrap: wrap;
}
.hint-inline {
  color: var(--color-text-tertiary);
}
.pagination-controls {
  display: flex;
  align-items: center;
  gap: 7px;
  flex-wrap: wrap;
}
.density-picker {
  display: inline-flex;
  padding: 2px;
  border: 1px solid var(--color-border);
  border-radius: var(--radius-sm);
  background: var(--color-surface-2);
  margin-right: 4px;
}
.density-btn {
  min-width: 28px;
  height: 22px;
  padding: 0 6px;
  border-radius: 3px;
  font-size: 11px;
  color: var(--color-text-secondary);
  font-variant-numeric: tabular-nums;
  transition: background-color var(--transition-fast), color var(--transition-fast);
}
.density-btn:hover {
  color: var(--color-gray-900);
}
.density-btn.active {
  background: var(--color-surface);
  color: var(--color-primary-dark);
  font-weight: 600;
  box-shadow: var(--shadow-sm);
}
.page-pagination input {
  width: 46px;
  text-align: center;
  padding: 3px 4px;
  border: 1px solid var(--color-border-strong);
  border-radius: var(--radius-sm);
  color: var(--color-gray-900);
  background: var(--color-surface);
}
.page-pagination .btn {
  min-height: 26px;
  padding: 2px 9px;
}
.page-grid {
  position: relative;
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(146px, 1fr));
  gap: 12px;
}
.page-card {
  position: relative;
  min-width: 0;
  padding: 9px;
  background: var(--color-surface);
  border: 1px solid var(--color-border);
  border-radius: var(--radius-lg);
  transition: border-color var(--transition-fast), box-shadow var(--transition-fast), opacity var(--transition-fast);
}
.page-card:hover:not(.dragging) {
  border-color: var(--color-border-strong);
  box-shadow: var(--shadow-sm);
}
.page-card.selected {
  border-color: var(--color-primary);
  box-shadow: 0 0 0 2px var(--color-primary-light);
}
.page-card.selected .thumbnail {
  background: var(--color-primary-bg);
}
.page-card.dragging {
  opacity: 0.4;
}
.page-card.drop-target::after {
  content: "";
  position: absolute;
  left: -8px;
  top: 8px;
  bottom: 8px;
  width: 3px;
  border-radius: 3px;
  background: var(--color-primary);
}
.page-sort-enter-active {
  transition: opacity 150ms ease;
}
.page-sort-leave-active {
  position: absolute;
  pointer-events: none;
  transition: opacity 120ms ease;
}
.page-sort-enter-from,
.page-sort-leave-to {
  opacity: 0;
}
.page-sort-move {
  transition: transform 220ms var(--motion-out);
}
.page-card.marked {
  border-top: 3px solid var(--color-warning);
  padding-top: 7px;
}
.page-top {
  display: flex;
  justify-content: space-between;
  align-items: center;
  height: 20px;
  margin-bottom: 7px;
  font-size: 12px;
}
.page-top label {
  display: flex;
  gap: 6px;
  align-items: center;
  cursor: pointer;
}
.page-top input {
  accent-color: var(--color-primary);
}
.page-num {
  font-variant-numeric: tabular-nums;
  color: var(--color-gray-700);
  font-weight: 500;
}
.page-badge {
  color: var(--color-warning-text);
  font-size: 11px;
  font-weight: 500;
  background: var(--color-warning-surface);
  border: 1px solid var(--color-warning-border);
  border-radius: var(--radius-sm);
  padding: 1px 5px;
}
.thumbnail-frame {
  position: relative;
}
.thumbnail {
  width: 100%;
  height: 162px;
  border: 0;
  border-radius: var(--radius-sm);
  background: var(--color-media-well);
  overflow: hidden;
  cursor: zoom-in;
  display: flex;
  align-items: center;
  justify-content: center;
  transition: background-color var(--transition-fast);
}
.thumbnail.is-selectable {
  cursor: pointer;
}
.thumbnail img {
  width: 84%;
  height: 84%;
  object-fit: contain;
  filter: var(--thumb-img-filter);
  transition: transform 180ms var(--motion-out), filter 160ms ease;
  animation: imageReveal 140ms ease;
}
.page-card:hover .thumbnail img,
.page-card.selected .thumbnail img {
  filter: var(--thumb-img-filter-hover);
}
.zoom-trigger {
  position: absolute;
  top: 6px;
  right: 6px;
  width: 26px;
  height: 26px;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  border-radius: var(--radius-sm);
  border: 1px solid var(--glass-float-border);
  background: var(--glass-float-bg);
  backdrop-filter: blur(8px);
  -webkit-backdrop-filter: blur(8px);
  color: var(--color-gray-700);
  opacity: 0;
  transition: opacity var(--transition-fast), color var(--transition-fast), border-color var(--transition-fast);
}
.page-card:hover .zoom-trigger,
.page-card:focus-within .zoom-trigger,
.zoom-trigger:focus-visible {
  opacity: 1;
}
.zoom-trigger:hover {
  color: var(--color-primary-dark);
  border-color: var(--color-primary);
}
.placeholder {
  font-size: 11px;
  color: var(--color-text-tertiary);
  padding: 0 8px;
  text-align: center;
}
.page-caption {
  margin-top: 8px;
  display: grid;
  gap: 2px;
  font-size: 12px;
}
.page-caption > span {
  white-space: nowrap;
  text-overflow: ellipsis;
  overflow: hidden;
  color: var(--color-gray-800);
}
.page-caption small {
  font-size: 11px;
  color: var(--color-text-secondary);
}
.grid-error {
  color: var(--color-warning-text);
  background: var(--color-warning-surface);
  border: 1px solid var(--color-warning-border);
  border-radius: var(--radius);
  padding: 8px 10px;
  margin-bottom: 10px;
  font-size: 12px;
  overflow-wrap: anywhere;
  display: flex;
  align-items: center;
  gap: 8px;
}
.page-preview-dialog {
  margin: auto;
  padding: 0;
  width: min(940px, 92vw);
  height: min(860px, 88vh);
  border: 1px solid var(--glass-float-border);
  border-radius: var(--radius-xl);
  color: var(--color-text-primary);
  background: var(--glass-float-bg);
  backdrop-filter: blur(var(--glass-blur)) var(--glass-saturate);
  -webkit-backdrop-filter: blur(var(--glass-blur)) var(--glass-saturate);
  box-shadow: var(--glass-float-shadow);
  overflow: hidden;
}
.page-preview-dialog::backdrop {
  background: var(--overlay-backdrop);
  backdrop-filter: blur(6px);
}
.page-preview-dialog[open] {
  display: flex;
  flex-direction: column;
  animation: dialogReveal 150ms var(--motion-out);
}
.lightbox-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 12px 16px;
  border-bottom: 1px solid var(--color-border);
  background: var(--color-surface);
  flex-shrink: 0;
}
.lightbox-title {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}
.lightbox-title strong {
  font-size: 13px;
  color: var(--color-gray-900);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.lightbox-meta {
  font-size: 11px;
  color: var(--color-text-secondary);
  font-variant-numeric: tabular-nums;
}
.lightbox-actions {
  display: flex;
  align-items: center;
  gap: 6px;
  flex-shrink: 0;
}
.lightbox-nav {
  display: inline-flex;
  gap: 4px;
}
.large-page {
  flex: 1;
  min-height: 0;
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 18px;
  overflow: auto;
  background: var(--color-media-well);
}
.large-page img {
  object-fit: contain;
  max-width: 92%;
  max-height: 92%;
  box-shadow: var(--shadow-md);
  transition: transform 180ms var(--motion-out);
  animation: imageReveal 140ms ease;
}
.large-page p {
  font-size: 13px;
  color: var(--color-text-secondary);
}
/* Overlay coordinates track the image itself, excluding the letterbox. */
.page-image {
  display: contents;
}
.has-overlay {
  container-type: size;
}
.has-overlay .page-image {
  display: block;
  position: relative;
  flex: none;
  line-height: 0;
}
.has-overlay .page-image img {
  display: block;
  width: auto;
  height: auto;
  max-width: 84cqw;
  max-height: 84cqh;
}
.large-page.has-overlay .page-image img {
  max-width: 92cqw;
  max-height: 92cqh;
}
@media (prefers-reduced-motion: reduce) {
  .thumbnail img,
  .page-card,
  .large-page img {
    transition: none;
  }
}
</style>
