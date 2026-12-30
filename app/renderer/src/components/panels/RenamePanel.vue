<script setup lang="ts">
import { ref, computed, watch, toRaw, onActivated, onBeforeUnmount, onMounted, onDeactivated, nextTick, shallowRef, triggerRef } from "vue";
import InsertTab from "./rename/InsertTab.vue";
import ReplaceTab from "./rename/ReplaceTab.vue";
import DeleteTab from "./rename/DeleteTab.vue";
import SmartTab from "./rename/SmartTab.vue";
import CustomTab from "./rename/CustomTab.vue";
import type { FileOperation, RenameRule, RenamePreviewItem, ExecuteSummary } from "../../env";
import { dialogState, useAppDialog } from "../../composables/useAppDialog";
import { useToast } from "../../composables/useToast";
import { fileBasename, formatEngineError } from "../../utils";
import PanelBanner from "../common/PanelBanner.vue";
import AppTabs from "../common/AppTabs.vue";
import AppIcon from "../common/AppIcon.vue";

type TabKey = "insert" | "replace" | "delete" | "smart" | "custom";
type NaturalSortPart = { type: "number"; value: number } | { type: "text"; value: string };

const tabs: { key: TabKey; label: string }[] = [
  { key: "insert", label: "插入" },
  { key: "replace", label: "替换" },
  { key: "delete", label: "删除" },
  { key: "smart", label: "智能识别" },
  { key: "custom", label: "自定义" },
];

const ruleLabels: Record<RenameRule["type"], string> = {
  insert_text: "插入字符",
  insert_number: "插入编号",
  replace_text: "替换文字",
  delete_chars: "删除字符",
  keep_chars: "保留字符",
  smart_recognize: "智能识别",
  change_extension: "修改扩展名",
  uniform_name: "统一名称",
};

const activeTab = ref<TabKey>("insert");
const dialog = useAppDialog();
const toast = useToast();
const files = ref<string[]>([]);
const selected = ref<Set<string>>(new Set());
const previews = ref<RenamePreviewItem[]>([]);
const outputDir = ref("");
const pendingAction = ref<"execute" | "confirm" | "undo" | null>(null);
const executing = computed(() => pendingAction.value !== null);
let actionToast: number | undefined;
const actionError = ref("");
const previewError = ref("");
const error = computed(() => actionError.value || numberError.value || previewError.value || nameConflict.value);
const summary = ref<ExecuteSummary | null>(null);
const lastOperations = ref<FileOperation[]>([]);
const undoToken = ref("");

function dismissActionToast() {
  if (actionToast !== undefined) toast.dismiss(actionToast);
  actionToast = undefined;
}

function renameResult(result: ExecuteSummary) {
  // Older engines include unchanged names in the successful operation count.
  const unchanged = result.unchanged ?? (result.operations || []).filter(
    op => op.success && op.original_path === op.new_path,
  ).length;
  const changed = Math.max(0, result.successful - unchanged);
  const copied = result.operations?.some(op => op.operation_type === "copy");
  const parts = [];
  if (changed) parts.push(`已${copied ? "复制" : "重命名"} ${changed} 个文件`);
  if (unchanged) parts.push(`${unchanged} 个文件名未改变`);
  if (result.failed) parts.push(`${result.failed} 个失败`);
  return { message: parts.join("，") || "没有需要修改的文件", changed };
}

const summaryMessage = computed(() => summary.value ? renameResult(summary.value).message : "");
const insertTabRules = ref<RenameRule[]>([]);
const replaceTabRules = ref<RenameRule[]>([]);
const deleteTabRules = ref<RenameRule[]>([]);
const smartTabRules = ref<RenameRule[]>([]);
const customTabRules = ref<RenameRule[]>([]);

const sortDir = ref<"asc" | "desc" | null>(null);
const sortMode = ref<"name" | "size">("name");
const sortMenuOpen = ref(false);
const sortBtnRef = ref<HTMLButtonElement | null>(null);
const sortMenuRef = ref<HTMLDivElement | null>(null);
const sortMenuStyle = ref<Record<string, string>>({});
const draggingFile = ref<string | null>(null);
const dragTargetFile = ref<string | null>(null);
// #12 拖拽插入位置指示线：before / after / null
const dragTargetPos = ref<"before" | "after" | null>(null);
const rowDragPointerId = ref<number | null>(null);
const rowDragColumnX = ref<number | null>(null);
const rowDragLastMoveAt = ref(0);
const fileSizes = shallowRef<Map<string, number>>(new Map());
const tableWrapRef = ref<HTMLElement | null>(null);
const tableScrollTop = ref(0);
const tableViewportHeight = ref(0);
const RENAME_ROW_HEIGHT = 36;
const RENAME_ROW_OVERSCAN = 12;
let tableResizeObserver: ResizeObserver | null = null;

function naturalSortKey(name: string): NaturalSortPart[] {
  const stem = name.replace(/\.[^/.]*$/, "");
  return (stem.match(/\d+|\D+/g) || [stem]).map((part) => (
    /^\d+$/.test(part)
      ? { type: "number", value: Number(part) }
      : { type: "text", value: part.toLocaleLowerCase() }
  ));
}

function compareNaturalNames(a: string, b: string) {
  const ka = naturalSortKey(a);
  const kb = naturalSortKey(b);
  for (let i = 0; i < Math.max(ka.length, kb.length); i++) {
    const va = ka[i];
    const vb = kb[i];
    if (!va) return -1;
    if (!vb) return 1;
    if (va.type === vb.type) {
      if (va.value < vb.value) return -1;
      if (va.value > vb.value) return 1;
    } else {
      return va.type === "number" ? -1 : 1;
    }
  }
  return 0;
}

const insertionIndex = computed(() => new Map(files.value.map((file, index) => [file, index])));

const sortedFiles = computed(() => {
  if (!sortDir.value) return files.value;
  const arr = [...files.value];
  arr.sort((a, b) => {
    if (sortMode.value === "size") {
      const sa = fileSizes.value.get(a) || 0;
      const sb = fileSizes.value.get(b) || 0;
      if (sa !== sb) return sortDir.value === "asc" ? sa - sb : sb - sa;
    } else {
      const result = compareNaturalNames(fileBasename(a), fileBasename(b));
      if (result !== 0) return sortDir.value === "asc" ? result : -result;
    }
    return (insertionIndex.value.get(a) || 0) - (insertionIndex.value.get(b) || 0);
  });
  return arr;
});

const visibleWindow = computed(() => {
  const total = sortedFiles.value.length;
  if (total <= 300) return { files: sortedFiles.value, start: 0, top: 0, bottom: 0 };
  const visibleCount = Math.max(1, Math.ceil(tableViewportHeight.value / RENAME_ROW_HEIGHT));
  const start = Math.max(0, Math.floor(tableScrollTop.value / RENAME_ROW_HEIGHT) - RENAME_ROW_OVERSCAN);
  const end = Math.min(total, start + visibleCount + RENAME_ROW_OVERSCAN * 2);
  return {
    files: sortedFiles.value.slice(start, end),
    start,
    top: start * RENAME_ROW_HEIGHT,
    bottom: Math.max(0, (total - end) * RENAME_ROW_HEIGHT),
  };
});

function syncTableViewport() {
  const element = tableWrapRef.value;
  if (!element) return;
  tableScrollTop.value = element.scrollTop;
  tableViewportHeight.value = element.clientHeight;
}

const targetFiles = computed(() =>
  sortedFiles.value.filter((p) => selected.value.has(p)),
);

function isEffectiveRule(rule: RenameRule) {
  if (rule.type === "insert_text") return Boolean(String(rule.text || "").trim());
  if (rule.type === "replace_text") return Boolean(String(rule.find || ""));
  if (rule.type === "delete_chars") {
    if (rule.delete_type === "删除指定字符") return Boolean(String(rule.chars || "").trim());
    if (rule.delete_type === "删除前N个字符" || rule.delete_type === "删除后N个字符") return Number(rule.count || 0) > 0;
    return Boolean((rule.targets || []).length || String(rule.custom_chars || "").trim());
  }
  if (rule.type === "keep_chars") {
    return rule.mode === "range"
      ? Boolean(String(rule.range || "").trim())
      : Boolean(String(rule.chars || "").trim());
  }
  if (rule.type === "uniform_name") return Boolean(String(rule.base_name || "").trim());
  if (rule.type === "change_extension") {
    return Boolean(String(rule.new_ext || "").trim());
  }
  if (rule.type === "smart_recognize") {
    return Boolean(rule.mode && typeof rule.mode === "string");
  }
  return true;
}

const sharedInsertNumberRule = computed(() => (
  insertTabRules.value.find((rule) => rule.type === "insert_number")
  || customTabRules.value.find((rule) => rule.type === "insert_number")
));

const numberError = computed(() => {
  const rule = sharedInsertNumberRule.value;
  if (!rule) return "";
  if (![rule.start, rule.step, rule.digits].every(n => n !== "" && Number.isSafeInteger(n) && n > 0)) {
    return "编号的初始值、递增量和位数须为正整数。";
  }
  return Number(rule.digits) > 255 ? "编号位数不能超过 255。" : "";
});

const customRuleOrder = ref<RenameRule["type"][]>([]);

const currentRules = computed(() => {
  const base = customTabRules.value.filter(rule => rule.type === "uniform_name" && isEffectiveRule(rule));
  const number = sharedInsertNumberRule.value;
  // Keep existing insertion order unless a rule replaces the whole name.
  const numberLast = base.length > 0 || smartTabRules.value.some(
    rule => rule.type === "smart_recognize" && rule.position === "覆盖原名" && isEffectiveRule(rule),
  );
  const natural = [
    ...base,
    ...insertTabRules.value.filter((rule) => rule.type !== "insert_number"),
    ...(!numberLast && number ? [number] : []),
    ...replaceTabRules.value,
    ...deleteTabRules.value,
    ...smartTabRules.value,
    ...customTabRules.value.filter(rule => rule.type !== "insert_number" && rule.type !== "uniform_name"),
    ...(numberLast && number ? [number] : []),
  ].filter(isEffectiveRule);
  if (!customRuleOrder.value.length) return natural;
  // Keep newly enabled rules in their natural slots (e.g. a new base name first).
  // Only reorder the rules the user actually moved.
  const byType = new Map(natural.map(rule => [rule.type, rule]));
  const ordered = customRuleOrder.value.flatMap(type => byType.get(type) ?? []);
  const ranked = new Set(customRuleOrder.value);
  let next = 0;
  return natural.map(rule => ranked.has(rule.type) ? ordered[next++] : rule);
});

function moveRule(type: RenameRule["type"], delta: -1 | 1) {
  if (executing.value) return;
  const order = currentRules.value.map((rule) => rule.type);
  const index = order.indexOf(type);
  const target = index + delta;
  if (index < 0 || target < 0 || target >= order.length) return;
  const next = [...order];
  [next[index], next[target]] = [next[target], next[index]];
  customRuleOrder.value = next;
}

function removeRule(type: RenameRule["type"]) {
  if (executing.value) return;
  customRuleOrder.value = customRuleOrder.value.filter((item) => item !== type);
  for (const rules of [insertTabRules, replaceTabRules, deleteTabRules, smartTabRules, customTabRules]) {
    if (rules.value.some(rule => rule.type === type)) rules.value = rules.value.filter(rule => rule.type !== type);
  }
}

const customEditorRules = computed(() => [
  ...customTabRules.value.filter((rule) => rule.type !== "insert_number"),
  ...(sharedInsertNumberRule.value ? [sharedInsertNumberRule.value] : []),
]);

function updateCustomEditorRules(rules: RenameRule[]) {
  const numberRule = rules.find((rule) => rule.type === "insert_number");
  customTabRules.value = rules.filter((rule) => rule.type !== "insert_number");
  insertTabRules.value = [
    ...insertTabRules.value.filter((rule) => rule.type !== "insert_number"),
    ...(numberRule ? [numberRule] : []),
  ];
}

const bridgeFiles = computed(() => [...targetFiles.value]);
const bridgeRules = computed(() => currentRules.value.map((rule) => structuredClone(toRaw(rule))));

function toggleNameSort() {
  const wasNameSort = sortMode.value === "name";
  sortMode.value = "name";
  sortDir.value = !wasNameSort || !sortDir.value || sortDir.value === "desc" ? "asc" : "desc";
}

function setSort(mode: "name" | "size", dir: "asc" | "desc") {
  sortMode.value = mode;
  sortDir.value = dir;
  sortMenuOpen.value = false;
  nextTick(() => sortBtnRef.value?.focus());
}

function beginRowDrag(path: string, e: PointerEvent) {
  e.preventDefault();
  e.stopPropagation();
  if (sortDir.value) {
    files.value = [...sortedFiles.value];
    sortDir.value = null;
  }
  draggingFile.value = path;
  dragTargetFile.value = null;
  rowDragPointerId.value = e.pointerId;
  const opsCell = (e.currentTarget as HTMLElement).closest("td.col-ops");
  const rect = opsCell?.getBoundingClientRect();
  rowDragColumnX.value = rect ? rect.left + rect.width / 2 : e.clientX;
  document.body.style.cursor = "grabbing";
  document.body.style.userSelect = "none";
  window.addEventListener("pointermove", onRowDragMove);
  window.addEventListener("pointerup", endRowDrag);
  window.addEventListener("pointercancel", cancelRowDrag);
}


function onRowDragMove(e: PointerEvent) {
  if (!draggingFile.value || (rowDragPointerId.value !== null && e.pointerId !== rowDragPointerId.value)) return;
  const now = performance.now();
  if (now - rowDragLastMoveAt.value < 18) return;
  const element = document.elementFromPoint(rowDragColumnX.value ?? e.clientX, e.clientY) as HTMLElement | null;
  const opsCell = element?.closest("td.col-ops");
  const row = opsCell?.closest<HTMLTableRowElement>("tr[data-file-path]");
  const targetPath = row?.dataset.filePath || "";
  if (!row || !targetPath || targetPath === draggingFile.value) {
    dragTargetFile.value = null;
    dragTargetPos.value = null;
    return;
  }
  dragTargetFile.value = targetPath;
  // #12 根据指针 Y 与目标行中点判断插入位置（before / after）
  const rowRect = row.getBoundingClientRect();
  const midY = rowRect.top + rowRect.height / 2;
  const insertAfter = e.clientY >= midY;
  dragTargetPos.value = insertAfter ? "after" : "before";
  const sourceIndex = files.value.indexOf(draggingFile.value);
  const targetIndex = files.value.indexOf(targetPath);
  if (sourceIndex < 0 || targetIndex < 0) return;
  // 实时重排：让用户直观看到拖拽效果；指示线由 dragTargetPos 驱动
  if (moveFileNearTarget(draggingFile.value, targetPath, insertAfter)) rowDragLastMoveAt.value = now;
}

function moveFileNearTarget(sourcePath: string, targetPath: string, insertAfter: boolean) {
  const next = [...files.value];
  const sourceIndex = next.indexOf(sourcePath);
  if (sourceIndex < 0) return false;
  next.splice(sourceIndex, 1);
  const targetIndex = next.indexOf(targetPath);
  if (targetIndex < 0) return false;
  const insertIndex = targetIndex + (insertAfter ? 1 : 0);
  next.splice(insertIndex, 0, sourcePath);
  const changed = next.some((file, index) => file !== files.value[index]);
  if (changed) files.value = next;
  return changed;
}

function cleanupRowDrag() {
  window.removeEventListener("pointermove", onRowDragMove);
  window.removeEventListener("pointerup", endRowDrag);
  window.removeEventListener("pointercancel", cancelRowDrag);
  rowDragPointerId.value = null;
  rowDragColumnX.value = null;
  rowDragLastMoveAt.value = 0;
  document.body.style.cursor = "";
  document.body.style.userSelect = "";
}

function finishRowDrag() {
  cleanupRowDrag();
  draggingFile.value = null;
  dragTargetFile.value = null;
  dragTargetPos.value = null;
}

function cancelRowDrag() {
  finishRowDrag();
}

function endRowDrag(e: PointerEvent) {
  if (rowDragPointerId.value !== null && e.pointerId !== rowDragPointerId.value) return;
  finishRowDrag();
  summary.value = null;
}

function openSortMenu(e: MouseEvent | KeyboardEvent) {
  e.stopPropagation();
  const btn = e.currentTarget as HTMLElement;
  const rect = btn.getBoundingClientRect();
  const menuWidth = 150;
  const left = Math.min(rect.left, window.innerWidth - menuWidth - 8);
  sortMenuStyle.value = {
    top: `${rect.bottom + 4}px`,
    left: `${Math.max(8, left)}px`,
  };
  sortMenuOpen.value = !sortMenuOpen.value;
  if (sortMenuOpen.value) nextTick(() => sortMenuRef.value?.querySelector<HTMLButtonElement>("button")?.focus());
}

function closeSortMenu() {
  sortMenuOpen.value = false;
}

function onSortTriggerKeydown(event: KeyboardEvent) {
  if (event.key === "Escape") { closeSortMenu(); return; }
  if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
  event.preventDefault();
  if (!sortMenuOpen.value) openSortMenu(event);
  else sortMenuRef.value?.querySelector<HTMLButtonElement>("button")?.focus();
}

function onSortMenuKeydown(event: KeyboardEvent) {
  if (event.key === "Escape" || event.key === "Tab") {
    if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); }
    closeSortMenu();
    sortBtnRef.value?.focus();
    return;
  }
  if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) return;
  event.preventDefault();
  const items = Array.from(sortMenuRef.value?.querySelectorAll<HTMLButtonElement>("button") || []);
  const current = items.indexOf(document.activeElement as HTMLButtonElement);
  const index = event.key === "Home" ? 0 : event.key === "End" ? items.length - 1
    : (current + (event.key === "ArrowDown" ? 1 : -1) + items.length) % items.length;
  items[index]?.focus();
}

function onSortFocusIn(event: FocusEvent) {
  const target = event.target as Node;
  if (!sortMenuRef.value?.contains(target) && !sortBtnRef.value?.contains(target)) closeSortMenu();
}

let panelActive = true;
let unsubscribeNativeDrop: (() => void) | null = null;

onActivated(() => { panelActive = true; });
onDeactivated(() => { panelActive = false; closeSortMenu(); cleanupRowDrag(); });

onBeforeUnmount(() => {
  unsubscribeNativeDrop?.();
  unsubscribeNativeDrop = null;
  if (previewTimer.value !== null) {
    clearTimeout(previewTimer.value);
    previewTimer.value = null;
  }
  document.removeEventListener("click", closeSortMenu);
  document.removeEventListener("focusin", onSortFocusIn);
  window.removeEventListener("resize", closeSortMenu);
  cleanupRowDrag();
  // 防御性移除列宽拖拽监听器，避免组件销毁时残留
  document.removeEventListener("mousemove", onColMove);
  document.removeEventListener("mouseup", onColUp);
  tableResizeObserver?.disconnect();
  tableResizeObserver = null;
});

onMounted(() => {
  unsubscribeNativeDrop = window.desktopAPI?.onFileDrop?.((paths) => {
    if (!panelActive || executing.value || !paths.length) return;
    if (dialogState.open || document.querySelector?.("dialog[open], .modal-backdrop")) return;
    void appendDroppedPaths(paths);
  }) ?? null;
  document.addEventListener("click", closeSortMenu);
  document.addEventListener("focusin", onSortFocusIn);
  window.addEventListener("resize", closeSortMenu);
  syncTableViewport();
  if (typeof ResizeObserver !== "undefined" && tableWrapRef.value) {
    tableResizeObserver = new ResizeObserver(syncTableViewport);
    tableResizeObserver.observe(tableWrapRef.value);
  }
});

const previewTimer = ref<number | null>(null);
const previewToken = ref(0);
const displayedPreview = ref(-1);
const nameConflict = computed(() => {
  if (outputDir.value || displayedPreview.value !== previewToken.value) return "";
  const targets = new Set<string>();
  for (const item of previews.value) {
    const source = item.old.replaceAll("\\", "/");
    const target = (source.slice(0, source.lastIndexOf("/") + 1) + item.new).toLowerCase();
    if (targets.has(target)) return `同一目录有多个文件将改为 ${item.new}，请添加编号或调整规则。`;
    targets.add(target);
  }
  return "";
});

watch(
  // Track the exact inputs sent to the engine, including rule reordering and
  // size-based sorting after asynchronous file metadata arrives.
  [targetFiles, currentRules],
  () => {
    if (executing.value) return;
    if (summary.value) dismissActionToast();
    summary.value = null;
    actionError.value = "";
    schedulePreview();
  },
  { flush: "sync" },
);
watch(outputDir, () => { summary.value = null; actionError.value = ""; });

function schedulePreview() {
  previewToken.value++;
  previews.value = [];
  previewError.value = "";
  if (previewTimer.value !== null) window.clearTimeout(previewTimer.value);
  previewTimer.value = window.setTimeout(() => {
    previewTimer.value = null;
    void doPreview();
  }, 220);
}

async function doPreview() {
  if (previewTimer.value !== null) window.clearTimeout(previewTimer.value);
  previewTimer.value = null;
  previewError.value = "";
  if ((executing.value && pendingAction.value !== "confirm") || numberError.value || !bridgeFiles.value.length || !window.engine || !bridgeRules.value.length) {
    previewToken.value++;
    previews.value = [];
    return;
  }
  const token = ++previewToken.value;
  const filesSnapshot = bridgeFiles.value;
  const rulesSnapshot = bridgeRules.value;
  try {
    const result = await window.engine.rename.preview(filesSnapshot, rulesSnapshot);
    if (token === previewToken.value) {
      if (result.length !== filesSnapshot.length || result.some((row, index) => row.old !== filesSnapshot[index])) {
        throw new Error("预览结果与当前选择不一致，请重新预览。");
      }
      previews.value = result;
      displayedPreview.value = token;
    }
  } catch (caught) {
    if (token === previewToken.value) {
      previews.value = [];
      previewError.value = formatEngineError(caught);
    }
  }
}

const previewMap = computed(() => {
  const m = new Map<string, string>();
  for (const it of previews.value) m.set(it.old, it.new);
  return m;
});
const renameBannerKind = computed<"info" | "success" | "warning" | "danger">(() => {
  if (executing.value) return "info";
  if (error.value) return "danger";
  if (summary.value) return summary.value.failed === 0 ? "success" : "warning";
  return "info";
});
const renameBannerIcon = computed<"rename" | "alert" | "check">(() => {
  if (error.value) return "alert";
  if (summary.value && summary.value.failed === 0) return "check";
  return "rename";
});
const renameBannerMessage = computed(() => {
  if (pendingAction.value === "confirm") return "等待确认撤销…";
  if (pendingAction.value === "undo") return "正在撤销上次修改…";
  if (executing.value) return `正在重命名 ${targetFiles.value.length} 个文件…`;
  if (error.value) return error.value;
  if (summary.value) return summaryMessage.value;
  if (!files.value.length) return "添加文件后选择规则，左侧实时查看原文件名与新文件名预览。";
  if (!currentRules.value.length) return `已添加 ${files.value.length} 个文件，选择或填写规则后开始生成预览。`;
  if (targetFiles.value.length && displayedPreview.value !== previewToken.value) return "正在更新文件名预览…";
  if (previews.value.length) return `实时预览已更新：已选择 ${targetFiles.value.length} / ${files.value.length} 个文件。`;
  return `已选择 ${targetFiles.value.length} / ${files.value.length} 个文件，规则准备就绪。`;
});

async function addFiles() {
  const result = await window.desktopAPI?.openFileDialog({ multi: true });
  if (result?.length) appendFiles(result);
}

async function appendDroppedPaths(paths: string[]) {
  if (executing.value || !paths.length) return;
  const api = window.desktopAPI;
  if (!api?.statPaths) {
    appendFiles(paths);
    return;
  }
  try {
    const stats = await api.statPaths(paths);
    if (executing.value) return;
    const resolvedFiles: string[] = [];
    let skipped = 0;
    for (const item of stats) {
      if (!item.ok) {
        skipped++;
        continue;
      }
      if (item.value.isFile) {
        resolvedFiles.push(item.value.path);
      } else if (item.value.isDirectory && api.readDirFiles) {
        try {
          const children = await api.readDirFiles(item.value.path);
          if (children.ok && children.value.length) resolvedFiles.push(...children.value);
          else skipped++;
        } catch {
          skipped++;
        }
      } else {
        skipped++;
      }
    }
    if (resolvedFiles.length) appendFiles(resolvedFiles);
    if (skipped > 0) {
      toast.info(resolvedFiles.length ? `已跳过 ${skipped} 个空文件夹或不可读项目` : "未在拖入的文件夹中找到可重命名的文件");
    }
  } catch {
    appendFiles(paths);
  }
}

function appendFiles(paths: string[]) {
  if (executing.value) return;
  const set = new Set(files.value);
  const selectedSet = new Set(selected.value);
  const addedPaths: string[] = [];
  for (const p of paths) {
    if (!p) continue;
    if (!set.has(p)) {
      set.add(p);
      addedPaths.push(p);
    }
  }
  const MAX_FILES = 5000;
  if (addedPaths.length + files.value.length > MAX_FILES) {
    const allowed = Math.max(0, MAX_FILES - files.value.length);
    if (allowed <= 0) {
      toast.info(`文件数量已达上限 ${MAX_FILES}，无法继续添加`);
      return;
    }
    addedPaths.splice(allowed);
    toast.info(`文件数量超过上限 ${MAX_FILES}，仅添加前 ${allowed} 个`);
  }
  const prevCount = files.value.length;
  files.value = [...files.value, ...addedPaths];
  const addedCount = files.value.length - prevCount;
  if (addedCount > 0) toast.success(`已添加 ${addedCount} 个文件`);
  for (const p of addedPaths) selectedSet.add(p);
  selected.value = new Set(files.value.filter((p) => selectedSet.has(p)));
  summary.value = null;
  updateFileSizes(addedPaths);
}

function updateFileSizes(paths: string[], replace = false) {
  if (replace) fileSizes.value = new Map();
  const targetPaths = Array.from(new Set(paths)).filter(Boolean);
  if (!targetPaths.length) return;
  if (window.desktopAPI?.statPaths) {
    const sizes = fileSizes.value;
    window.desktopAPI.statPaths(targetPaths).then((results) => {
      if (fileSizes.value !== sizes) return;
      const current = new Set(files.value);
      const failures: string[] = [];
      for (const result of results) {
        if (!result.ok) {
          failures.push(result.error.message);
          continue;
        }
        const stat = result.value;
        if (stat.isFile && stat.size >= 0 && current.has(stat.path)) {
          sizes.set(stat.path, stat.size);
        }
      }
      triggerRef(fileSizes);
      if (failures.length) {
        toast.info(`${failures.length} 个文件无法读取大小：${failures[0]}`);
      }
    }).catch(() => {
      if (fileSizes.value === sizes) toast.info("暂时无法读取文件大小");
    });
  }
}

function remapFiles(moved: Map<string, string>, removed = new Set<string>()) {
  if (!files.value.some(file => moved.has(file) || removed.has(file))) return;
  const remap = (file: string) => moved.get(file) || file;
  const keep = (file: string) => !removed.has(file);
  selected.value = new Set([...selected.value].filter(keep).map(remap));
  files.value = [...new Set(files.value.filter(keep).map(remap))];
  updateFileSizes(files.value, true);
}

async function previewAfterAction() {
  await nextTick();
  await doPreview();
}

function clearFiles() {
  if (executing.value) return;
  dismissActionToast();
  actionError.value = "";
  previewError.value = "";
  files.value = [];
  previews.value = [];
  selected.value = new Set();
  fileSizes.value = new Map();
  summary.value = null;
  lastOperations.value = [];
  undoToken.value = "";
}


function removeFile(path: string) {
  if (executing.value) return;
  files.value = files.value.filter((p) => p !== path);
  selected.value.delete(path);
  selected.value = new Set(selected.value);
  fileSizes.value.delete(path);
  triggerRef(fileSizes);
  summary.value = null;
}

function toggleAll(checked: boolean) {
  if (checked) selected.value = new Set(files.value);
  else selected.value = new Set();
}

function invertSelection() {
  const next = new Set<string>();
  for (const file of files.value) {
    if (!selected.value.has(file)) next.add(file);
  }
  selected.value = next;
}

function toggleOne(path: string, checked: boolean) {
  const next = new Set(selected.value);
  if (checked) next.add(path);
  else next.delete(path);
  selected.value = next;
}

const allChecked = computed(
  () => files.value.length > 0 && selected.value.size === files.value.length,
);
const indeterminate = computed(
  () => selected.value.size > 0 && selected.value.size < files.value.length,
);
const counterText = computed(() => `${selected.value.size}/${files.value.length}`);

const canRun = computed(() => targetFiles.value.length > 0 && currentRules.value.length > 0 &&
  displayedPreview.value === previewToken.value && !executing.value && !previewError.value && !numberError.value && !nameConflict.value);
const canUndo = computed(
  () => !executing.value && Boolean(undoToken.value) && lastOperations.value.some((o) => o.success),
);

function effectiveSaveMethod() {
  return outputDir.value ? "copy" : "overwrite";
}

async function execute() {
  if (!canRun.value || !window.engine) return;
  const method = effectiveSaveMethod();
  const output = outputDir.value;
  previewToken.value++;
  dismissActionToast();
  pendingAction.value = "execute";
  actionError.value = "";
  summary.value = null;
  try {
    const result = await window.engine.rename.execute(
      bridgeFiles.value,
      bridgeRules.value,
      method,
      output,
    );
    summary.value = result;
    const { message, changed } = renameResult(result);
    actionToast = result.failed ? toast.error(message) : changed ? toast.success(message) : toast.info(message);
    // #20 copy 与 overwrite 都生成 undo_token，都支持撤销，不再按 saveMethod 丢弃
    if (result.undo_token) {
      lastOperations.value = (result.operations || []).filter(
        op => op.success && op.new_path && op.original_path !== op.new_path,
      );
      undoToken.value = result.undo_token;
    }
    // #21 overwrite 模式下部分成功也要按 operations 更新列表，避免显示已被 rename 走的原路径
    if (method === "overwrite" && result.operations) {
      const opMap = new Map<string, string>();
      for (const op of result.operations) {
        if (op.success && op.original_path && op.new_path && op.original_path !== op.new_path) {
          opMap.set(op.original_path, op.new_path);
        }
      }
      remapFiles(opMap);
    }
  } catch (caught) {
    actionError.value = formatEngineError(caught);
  } finally {
    pendingAction.value = null;
  }
  await previewAfterAction();
}

async function undo() {
  if (!canUndo.value || !window.engine) return;
  pendingAction.value = "confirm";
  try {
    const count = lastOperations.value.length;
    const first = lastOperations.value[0];
    const copied = first.operation_type === "copy";
    const action = copied ? `将删除上次生成的 ${count} 个副本，原文件会保留。` : `将恢复上次修改的 ${count} 个文件的原名。`;
    const example = copied ? first.new_path : `${first.new_path} → ${fileBasename(first.original_path)}`;
    const confirmed = await dialog.confirm({
      title: "撤销重命名",
      message: `${action}\n${count === 1 ? "文件" : "首个文件"}：${example}`,
      kind: "warning",
      confirmText: "确认撤销",
    });
    if (!confirmed) return;
    dismissActionToast();
    pendingAction.value = "undo";
    previewToken.value++;
    const r = await window.engine.rename.undo(undoToken.value);
    // #25 只对 restored 中的 from→to 做映射，failed 的 path 保留当前路径
    if (r?.restored?.length) {
      const restoreMap = new Map<string, string>();
      const removed = new Set<string>();
      for (const item of r.restored) {
        if (item.operation === "copy") removed.add(item.from);
        else restoreMap.set(item.from, item.to);
      }
      remapFiles(restoreMap, removed);
    }
    // failed 的文件保持当前路径不变
    if (r?.failed?.length) {
      const restored = new Set((r.restored || []).map((item) => item.from));
      lastOperations.value = lastOperations.value.filter((op) => op.success && !restored.has(op.new_path));
    } else {
      lastOperations.value = [];
      undoToken.value = "";
    }
    summary.value = null;
    const restoredCount = r.restored.length;
    const failures = r.failed.length;
    const status = `已撤销 ${restoredCount} 个文件的操作`;
    actionError.value = failures
      ? `${status}，${failures} 个失败。${r.failed[0].error || r.failed[0].path || "请重试"}`
      : "";
    actionToast = failures ? toast.error(actionError.value) : toast.success(status);
  } catch (caught) {
    actionError.value = formatEngineError(caught);
  } finally {
    pendingAction.value = null;
  }
  await previewAfterAction();
}

async function pickOutputDir() {
  const dir = await window.desktopAPI?.openDirectoryDialog({ title: "选择重命名输出目录" });
  if (dir) {
    outputDir.value = dir;
  }
}


const colCheckWidth = ref(300);
const isResizingCol = ref(false);
const renameTableRef = ref<HTMLTableElement | null>(null);

const colCheckMinWidth = 190;
const colNameMinWidth = 220;
const colOpsWidth = 70;

function startColResize(e: MouseEvent) {
  e.preventDefault();
  isResizingCol.value = true;
  colResizeStartX = e.clientX;
  colResizeStartW = colCheckWidth.value;
  colResizeTable = renameTableRef.value;
  document.addEventListener("mousemove", onColMove);
  document.addEventListener("mouseup", onColUp);
}

// 列宽拖拽处理器提升为组件级命名函数，便于 onBeforeUnmount 防御性移除
let colResizeStartX = 0;
let colResizeStartW = 0;
let colResizeTable: HTMLTableElement | null = null;
function onColMove(ev: MouseEvent) {
  const delta = ev.clientX - colResizeStartX;
  const tableWidth = colResizeTable?.clientWidth || 0;
  const maxW = tableWidth
    ? tableWidth - colNameMinWidth - colOpsWidth
    : colResizeStartW;
  const newW = Math.max(colCheckMinWidth, Math.min(colResizeStartW + delta, Math.max(colCheckMinWidth, maxW)));
  colCheckWidth.value = newW;
}
function onColUp() {
  isResizingCol.value = false;
  document.removeEventListener("mousemove", onColMove);
  document.removeEventListener("mouseup", onColUp);
}
</script>

<template>
  <div class="rename-shell panel-shell panel-shell-responsive">
    <PanelBanner class="rename-banner" :kind="renameBannerKind" :icon="renameBannerIcon" title="批量重命名" :message="renameBannerMessage" hint="支持拖拽" />

    <!-- 主体：左大表 + 右 Tab 规则 -->
    <div class="rename-grid panel-grid">
      <!-- 左：文件名表格 -->
      <fieldset class="files-section glass-card section-card" :disabled="executing">
        <div class="toolbar section-toolbar">
          <button class="btn btn-primary" @click="addFiles">添加文件</button>
          <button class="btn btn-secondary" :disabled="!files.length" @click="clearFiles">
            清空列表
          </button>
          <span class="flex-1" />
          <button v-if="previewError" class="btn btn-outline" @click="doPreview">重试预览</button>
          <button class="btn btn-secondary" :disabled="!files.length" @click="invertSelection">反选</button>
        </div>
        <div ref="tableWrapRef" class="table-wrap drop-area" @scroll.passive="syncTableViewport">
          <table
            v-if="files.length"
            ref="renameTableRef"
            class="data-table rename-table"
            :class="{ 'row-sorting': draggingFile }"
            :style="{ '--col-check-width': colCheckWidth + 'px' }"
            :aria-rowcount="sortedFiles.length + 1"
          >
            <colgroup>
              <col class="col-check-def" />
              <col class="col-name-def" />
              <col class="col-ops-def" />
            </colgroup>
            <thead>
              <tr>
                <th class="col-check" scope="col">
                  <div class="header-sort-cell">
                    <label class="checkbox header-checkbox" @click.stop>
                    <input
                      type="checkbox"
                      :checked="allChecked"
                      :indeterminate.prop="indeterminate"
                      @change="toggleAll(($event.target as HTMLInputElement).checked)"
                    />
                    </label>
                    <button class="header-label" type="button" @click="toggleNameSort">
                      原文件名({{ counterText }})
                    </button>
                    <button
                      ref="sortBtnRef"
                      class="sort-btn"
                      type="button"
                      title="排序选项"
                      aria-label="打开排序选项"
                      aria-haspopup="menu"
                      :aria-expanded="sortMenuOpen"
                      aria-controls="rename-sort-menu"
                      @click="openSortMenu"
                      @keydown="onSortTriggerKeydown"
                    >
                      <span class="sort-indicator" :class="{ unsorted: !sortDir, asc: sortDir === 'asc', desc: sortDir === 'desc' }">
                        <span class="sort-triangle sort-triangle-up"></span>
                        <span class="sort-triangle sort-triangle-down"></span>
                      </span>
                    </button>
                  </div>
                  <span
                    class="col-resize-handle"
                    :class="{ active: isResizingCol }"
                    @mousedown="startColResize"
                  ></span>
                </th>
                <th class="col-name" scope="col">
                  新文件名
                </th>
                <th class="col-ops" scope="col"></th>
              </tr>
            </thead>
            <tbody>
              <tr v-if="visibleWindow.top" class="virtual-spacer-row" aria-hidden="true">
                <td colspan="3" :style="{ height: `${visibleWindow.top}px` }"></td>
              </tr>
              <tr
                v-for="(f, visibleIndex) in visibleWindow.files"
                :key="f"
                :data-file-path="f"
                :aria-rowindex="visibleWindow.start + visibleIndex + 2"
                :class="{
                  'diff-row': previewMap.get(f) && previewMap.get(f) !== fileBasename(f),
                  'row-dragging': draggingFile === f,
                  'row-drop-target': dragTargetFile === f,
                  'row-drop-target-before': dragTargetFile === f && dragTargetPos === 'before',
                  'row-drop-target-after': dragTargetFile === f && dragTargetPos === 'after',
                }"
              >
                <td class="col-check">
                  <label class="checkbox">
                    <input
                      type="checkbox"
                      :checked="selected.has(f)"
                      @change="toggleOne(f, ($event.target as HTMLInputElement).checked)"
                    />
                    <span class="truncate selectable" :title="f" :class="{ 'diff-old': previewMap.get(f) && previewMap.get(f) !== fileBasename(f) }">{{ fileBasename(f) }}</span>
                  </label>
                </td>
                <td class="col-name truncate selectable" :title="previewMap.get(f) || ''">
                  <span v-if="previewMap.get(f)" :class="{ 'diff-new': previewMap.get(f) !== fileBasename(f) }">{{ previewMap.get(f) }}</span>
                  <span v-else class="text-muted">—</span>
                </td>
                <td class="col-ops">
                  <div class="row-actions">
                    <button
                      class="row-drag-handle"
                      type="button"
                      title="拖动调整顺序"
                      aria-label="拖动调整文件顺序"
                      @pointerdown="beginRowDrag(f, $event)"
                    >
                      <span class="drag-handle-icon" aria-hidden="true"></span>
                    </button>
                    <button class="row-remove-btn" type="button" title="移除" aria-label="从列表移除文件" @click="removeFile(f)">
                      <AppIcon name="close" :size="13" />
                    </button>
                  </div>
                </td>
              </tr>
              <tr v-if="visibleWindow.bottom" class="virtual-spacer-row" aria-hidden="true">
                <td colspan="3" :style="{ height: `${visibleWindow.bottom}px` }"></td>
              </tr>
            </tbody>
          </table>
          <button v-else type="button" class="empty-state empty-drop-state empty-drop-trigger" :disabled="executing" @click="addFiles">
            <div class="empty-icon"><AppIcon name="rename" :size="28" /></div>
            <div class="empty-title">还没有添加文件</div>
            <div class="empty-hint">点击此处或拖拽文件到此处开始重命名</div>
          </button>
        </div>
      </fieldset>

      <!-- 右：Tab 规则面板 -->
      <section class="rules-section" :inert="executing">
        <AppTabs id="rename-rules" :model-value="activeTab" label="重命名规则" :options="tabs.map((tab) => ({ value: tab.key, label: tab.label }))" @update:model-value="activeTab = $event as TabKey" />
        <div v-if="currentRules.length" class="active-rules" role="group" aria-label="生效规则，按执行顺序排列">
          <span>执行顺序</span>
          <span v-for="(rule, index) in currentRules" :key="rule.type" class="rule-chip">
            <button v-if="currentRules.length > 1" type="button" class="rule-step-btn" :disabled="index === 0"
              :aria-label="`前移${ruleLabels[rule.type]}规则`" title="向前移动" @click="moveRule(rule.type, -1)">
              <AppIcon name="chevron-left" :size="11" />
            </button>
            <span class="rule-chip-label">{{ ruleLabels[rule.type] }}</span>
            <button v-if="currentRules.length > 1" type="button" class="rule-step-btn" :disabled="index === currentRules.length - 1"
              :aria-label="`后移${ruleLabels[rule.type]}规则`" title="向后移动" @click="moveRule(rule.type, 1)">
              <AppIcon name="chevron-right" :size="11" />
            </button>
            <button type="button" class="rule-remove-btn"
              :aria-label="`移除${ruleLabels[rule.type]}规则`" :title="`移除${ruleLabels[rule.type]}规则`"
              @click="removeRule(rule.type)">
              <AppIcon name="close" :size="12" />
            </button>
          </span>
        </div>
        <div class="tab-body glass-card section-card" :id="`rename-rules-${activeTab}-panel`" role="tabpanel" :aria-labelledby="`rename-rules-${activeTab}-tab`">
          <Transition name="tab-fade" mode="out-in">
          <InsertTab v-if="activeTab === 'insert'" :rules="insertTabRules" @update:rules="insertTabRules = $event" />
          <ReplaceTab v-else-if="activeTab === 'replace'" :rules="replaceTabRules" @update:rules="replaceTabRules = $event" />
          <DeleteTab v-else-if="activeTab === 'delete'" :rules="deleteTabRules" @update:rules="deleteTabRules = $event" />
          <SmartTab v-else-if="activeTab === 'smart'" :rules="smartTabRules" @update:rules="smartTabRules = $event" />
          <CustomTab v-else :rules="customEditorRules" @update:rules="updateCustomEditorRules" />
          </Transition>
        </div>

        <!-- 底部：选项与操作 -->
        <fieldset class="action-bar glass-card section-card action-footer" :disabled="executing">
          <!-- 选项与操作：一行内平铺 -->
          <div class="action-row action-main">
            <div class="option-group output-group">
              <label for="rename-output" class="output-label">保存到</label>
              <input id="rename-output" class="input flex-1" :value="outputDir" placeholder="原目录，修改原文件名" readonly :title="outputDir" />
              <button class="btn btn-outline" @click="pickOutputDir">选择目录</button>
              <button v-if="outputDir" class="btn btn-secondary" @click="outputDir = ''">清除</button>
            </div>
            <div class="action-controls">
              <button class="btn btn-outline" :disabled="!canUndo" :aria-busy="pendingAction === 'undo'" @click="undo">撤销</button>
              <button
                class="btn btn-primary btn-action"
                :disabled="!canRun"
                :aria-busy="pendingAction === 'execute'"
                @click="execute"
              >
                <span v-if="pendingAction === 'execute'" class="btn-spinner" aria-hidden="true" />
                {{ pendingAction === "execute" ? "执行中…" : "开始重命名" }}
              </button>
            </div>
          </div>
          <div v-if="error" class="error-line">{{ error }}</div>
          <div v-else-if="summary" class="summary-line" :class="summary.failed === 0 ? 'ok' : 'warn'">
            {{ summary.errors?.[0] || summaryMessage }}
          </div>
        </fieldset>
      </section>
    </div>

    <Teleport to="body">
      <Transition name="overlay-fade">
      <div v-if="sortMenuOpen" ref="sortMenuRef" id="rename-sort-menu" role="menu" aria-label="排序选项" class="sort-menu" :style="sortMenuStyle" @click.stop @keydown="onSortMenuKeydown">
        <button class="sort-menu-item" role="menuitemradio" tabindex="-1" :aria-checked="sortMode === 'name' && sortDir === 'asc'" :class="{ active: sortMode === 'name' && sortDir === 'asc' }" @click="setSort('name', 'asc')">按文件名升序</button>
        <button class="sort-menu-item" role="menuitemradio" tabindex="-1" :aria-checked="sortMode === 'name' && sortDir === 'desc'" :class="{ active: sortMode === 'name' && sortDir === 'desc' }" @click="setSort('name', 'desc')">按文件名降序</button>
        <div class="sort-menu-sep"></div>
        <button class="sort-menu-item" role="menuitemradio" tabindex="-1" :aria-checked="sortMode === 'size' && sortDir === 'asc'" :class="{ active: sortMode === 'size' && sortDir === 'asc' }" @click="setSort('size', 'asc')">按文件大小升序</button>
        <button class="sort-menu-item" role="menuitemradio" tabindex="-1" :aria-checked="sortMode === 'size' && sortDir === 'desc'" :class="{ active: sortMode === 'size' && sortDir === 'desc' }" @click="setSort('size', 'desc')">按文件大小降序</button>
      </div>
      </Transition>
    </Teleport>
  </div>
</template>

<style scoped>
.rename-grid {
  --panel-grid-columns: minmax(470px, 1.18fr) minmax(320px, 1fr);
}
.table-wrap {
  flex: 1 1 0;
  min-height: 0;
  overflow: auto;
  border: 1px solid var(--color-border);
  border-radius: var(--radius);
  background: var(--color-surface);
}
.empty-drop-state {
  width: 100%;
  height: 100%;
  min-height: 240px;
  box-sizing: border-box;
}
.empty-drop-trigger {
  border: 1px dashed var(--color-border-strong);
  border-radius: var(--radius);
  background: var(--color-surface-subtle);
  cursor: pointer;
  transition: background-color var(--transition-fast), border-color var(--transition-fast);
}
.empty-drop-trigger:hover:not(:disabled) {
  background: var(--color-primary-bg);
  border-color: var(--color-primary);
}
.rename-table {
  --col-check-min-width: 190px;
  --col-name-min-width: 220px;
  --col-ops-width: 70px;
  font-size: var(--font-md);
  table-layout: fixed;
  width: 100%;
  min-width: calc(var(--col-check-min-width) + var(--col-name-min-width) + var(--col-ops-width));
}
.rename-table .col-check-def {
  width: var(--col-check-width, 300px);
}
.rename-table .col-name-def {
  width: auto;
}
.rename-table .col-ops-def {
  width: var(--col-ops-width);
}
.rename-table th {
  background: var(--color-gray-50);
  color: var(--color-gray-700);
  font-weight: 600;
  white-space: nowrap;
  height: 28px;
  position: relative;
}
.rename-table th,
.rename-table td {
  overflow: hidden;
}
.rename-table .col-name {
  min-width: var(--col-name-min-width);
}
.rename-table .col-ops {
  width: var(--col-ops-width);
  min-width: var(--col-ops-width);
  max-width: var(--col-ops-width);
  padding-left: 8px;
  padding-right: 12px;
  text-align: center;
}
.rename-table th.col-check span { font-weight: 700; color: var(--color-gray-800); }
.rename-table td.col-check .checkbox span { color: var(--color-gray-800); }
.table-wrap .empty-state {
  padding: 48px 16px;
  color: var(--color-gray-500);
}
.empty-title { font-size: var(--font-md); font-weight: 600; color: var(--color-gray-700); }

/* 文件行悬浮微浮 */
.rename-table tbody tr {
  position: relative;
  transition: background-color var(--transition-fast), opacity 120ms ease, transform 170ms cubic-bezier(0.2, 0.8, 0.2, 1), filter 140ms ease, box-shadow 140ms ease;
}
.rename-table tbody tr:not(.virtual-spacer-row) {
  height: 36px;
}
.rename-table .virtual-spacer-row,
.rename-table .virtual-spacer-row:hover {
  height: auto;
  background: transparent;
}
.rename-table .virtual-spacer-row td {
  padding: 0;
  border: 0;
}
.rename-row-move {
  transition: transform 170ms cubic-bezier(0.2, 0.8, 0.2, 1);
}
.rename-table.row-sorting {
  cursor: grabbing;
}
.rename-table.row-sorting tbody tr:not(.row-dragging) {
  opacity: 0.72;
  filter: saturate(0.86);
}
.rename-table.row-sorting tbody tr:hover {
  background: transparent;
}
.rename-table tbody tr:hover {
  background: var(--color-hover);
}
.rename-table tbody tr.row-dragging {
  opacity: 1;
  filter: none;
  background: var(--color-surface);
  z-index: 4;
  box-shadow: var(--shadow-md), 0 0 0 1px var(--color-primary);
}
.rename-table tbody tr.row-drop-target {
  background: var(--color-primary-bg);
}
.rename-table.row-sorting tbody tr.row-drop-target:not(.row-dragging) {
  opacity: 0.86;
}
/* #12 拖拽插入位置指示线 */
.rename-table tbody tr.row-drop-target-before::before {
  content: "";
  position: absolute;
  top: 0;
  left: 0;
  right: 0;
  height: 2px;
  background: var(--color-primary);
  z-index: 10;
  pointer-events: none;
}
.rename-table tbody tr.row-drop-target-after::after {
  content: "";
  position: absolute;
  bottom: 0;
  left: 0;
  right: 0;
  height: 2px;
  background: var(--color-primary);
  z-index: 10;
  pointer-events: none;
}
/* #11 执行按钮 spinner */
.btn-spinner {
  display: inline-block;
  width: 14px;
  height: 14px;
  border: 2px solid currentColor;
  border-top-color: transparent;
  border-radius: 50%;
  animation: rename-spin 0.6s linear infinite;
  margin-right: 6px;
  vertical-align: middle;
}
@keyframes rename-spin {
  to { transform: rotate(360deg); }
}
.row-actions {
  display: inline-flex;
  align-items: center;
  justify-content: flex-end;
  gap: 4px;
  opacity: 0;
  transform: translateX(2px);
  width: 100%;
  transition: opacity var(--transition-fast), transform var(--transition-fast);
}
.rename-table tbody tr:hover .row-actions,
.rename-table tbody tr.row-dragging .row-actions,
.rename-table tbody tr.row-drop-target .row-actions {
  opacity: 1;
  transform: translateX(0);
}
.row-drag-handle,
.row-remove-btn {
  width: 22px;
  height: 22px;
  padding: 0;
  border: 1px solid transparent;
  border-radius: 6px;
  background: transparent;
  color: var(--color-gray-600);
  display: inline-flex;
  align-items: center;
  justify-content: center;
  cursor: pointer;
  transition: background-color var(--transition-fast), border-color var(--transition-fast), color var(--transition-fast);
}
.row-drag-handle {
  cursor: grab;
}
.row-drag-handle:active {
  cursor: grabbing;
}
.rename-table.row-sorting .row-drag-handle {
  cursor: grabbing;
}
.drag-handle-icon {
  width: 12px;
  height: 12px;
  display: block;
  background-image: linear-gradient(currentColor, currentColor), linear-gradient(currentColor, currentColor), linear-gradient(currentColor, currentColor);
  background-size: 12px 1px, 12px 1px, 12px 1px;
  background-position: center 3px, center 6px, center 9px;
  background-repeat: no-repeat;
}
.row-drag-handle:hover {
  color: var(--color-primary-dark);
  background: var(--color-info-surface);
  border-color: var(--color-info-border);
}
.row-remove-btn:hover {
  color: var(--color-danger-text);
  background: var(--color-danger-surface);
  border-color: var(--color-danger-border);
}
.sort-btn {
  width: 18px;
  height: 18px;
  padding: 0;
  background: transparent;
  border: 1px solid transparent;
  border-radius: 4px;
  cursor: pointer;
  flex: 0 0 auto;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  transition: background-color var(--transition-fast), border-color var(--transition-fast);
}
.sort-btn:hover {
  background: var(--color-hover);
  border-color: var(--color-border);
}
.sort-indicator {
  width: 8px;
  height: 12px;
  display: inline-flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 2px;
}
.sort-triangle {
  width: 0;
  height: 0;
  border-left: 4px solid transparent;
  border-right: 4px solid transparent;
  transition: border-color var(--transition-fast), opacity var(--transition-fast);
}
.sort-triangle-up {
  border-bottom: 5px solid var(--color-gray-600);
}
.sort-triangle-down {
  border-top: 5px solid var(--color-gray-600);
}
.sort-indicator.asc .sort-triangle-up {
  border-bottom-color: var(--color-primary);
}
.sort-indicator.asc .sort-triangle-down {
  opacity: 0.25;
}
.sort-indicator.desc .sort-triangle-up {
  opacity: 0.25;
}
.sort-indicator.desc .sort-triangle-down {
  border-top-color: var(--color-primary);
}
.sort-indicator.unsorted .sort-triangle {
  opacity: 0.78;
}
.header-sort-cell {
  display: flex;
  align-items: center;
  gap: 4px;
  max-width: 100%;
  min-width: 0;
}
.header-checkbox {
  flex: 0 0 auto;
  padding: 0;
}
.header-label {
  display: inline-block;
  font-weight: 700;
  color: var(--color-gray-800);
  font-size: var(--font-md);
  padding: 0;
  border: 0;
  background: none;
  vertical-align: middle;
  cursor: pointer;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  text-align: left;
  min-width: 0;
}
.header-label:hover { color: var(--color-primary-dark); }
.col-check .checkbox {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  white-space: nowrap;
  max-width: 100%;
  min-width: 0;
}
.col-check .checkbox input[type="checkbox"] {
  flex-shrink: 0;
}
.col-check .checkbox .truncate,
.col-check .checkbox .header-label {
  min-width: 0;
}
.sort-menu {
  position: fixed;
  z-index: 9999;
  min-width: 150px;
  padding: 4px;
  border: 1px solid var(--glass-float-border);
  border-radius: var(--radius-lg);
  background: var(--glass-float-bg);
  backdrop-filter: blur(var(--glass-blur)) var(--glass-saturate);
  -webkit-backdrop-filter: blur(var(--glass-blur)) var(--glass-saturate);
  box-shadow: var(--glass-float-shadow);
}
.sort-menu-item {
  display: block;
  width: 100%;
  padding: 7px 12px;
  border: none;
  border-radius: var(--radius);
  background: none;
  text-align: left;
  font-size: var(--font-sm);
  color: var(--color-gray-700);
  cursor: pointer;
  transition: background-color var(--transition-fast);
}
.sort-menu-item:hover { background: var(--color-hover); }
.sort-menu-item.active { color: var(--color-primary); font-weight: 600; }
.sort-menu-sep { height: 1px; background: var(--color-border); margin: 4px 0; }
.col-resize-handle {
  position: absolute;
  right: 0;
  top: 0;
  bottom: 0;
  width: 4px;
  cursor: col-resize;
  z-index: 1;
}
.col-resize-handle::after {
  content: "";
  position: absolute;
  right: 0;
  top: 50%;
  transform: translateY(-50%);
  width: 2px;
  height: 50%;
  background: var(--color-gray-300);
  border-radius: 1px;
  transition: background-color var(--transition-fast);
}
.col-resize-handle:hover::after,
.col-resize-handle.active::after {
  background: var(--color-primary);
}
.rules-section {
  display: flex;
  flex-direction: column;
  min-height: 0;
  min-width: 0;
  overflow: hidden;
}
.active-rules {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  flex-shrink: 0;
  gap: 6px;
  color: var(--color-gray-600);
  font-size: var(--font-sm);
  padding: 6px 2px;
}
.rule-chip {
  display: inline-flex;
  align-items: center;
  gap: 3px;
  color: var(--color-primary-dark);
  background: var(--color-primary-bg);
  border: 1px solid var(--color-primary-light);
  padding: 3px 6px;
  border-radius: var(--radius);
}
.rule-chip-label {
  padding: 0 2px;
  font-weight: 500;
}
.rule-step-btn,
.rule-remove-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 18px;
  height: 18px;
  border-radius: var(--radius-sm);
  color: var(--color-primary-dark);
  transition: background-color var(--transition-fast), opacity var(--transition-fast);
}
.rule-step-btn:hover:not(:disabled),
.rule-remove-btn:hover:not(:disabled) {
  background: var(--color-primary-light);
}
.rule-step-btn:disabled {
  opacity: 0.3;
  cursor: not-allowed;
}
.tab-bar {
  display: grid;
  grid-template-columns: repeat(5, 1fr);
  margin-bottom: 10px;
  padding-top: 4px;
  flex-shrink: 0;
  min-width: 0;
}
.tab {
  height: 32px;
  padding: 0 8px;
  font-size: var(--font-md);
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
}
.tab-body {
  flex: 1 1 0;
  min-height: 0;
  overflow-y: auto;
  border: 1px solid var(--color-border);
  border-radius: var(--radius-lg);
  padding: 10px;
}
.action-bar {
  padding: 12px;
}
.action-row {
  display: flex;
  align-items: center;
  gap: var(--space-3);
  flex-wrap: wrap;
}
.action-main { display: flex; flex-direction: column; align-items: stretch; gap: 10px; }
.output-label { color: var(--color-gray-600); font-size: 12px; white-space: nowrap; }
.action-controls {
  justify-content: flex-end;
  display: flex;
  align-items: center;
  gap: var(--space-2);
  flex-wrap: wrap;
}
.output-group {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  flex: 0 0 auto;
  min-width: 0;
}
.action-copy {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
  color: var(--color-gray-600);
  font-size: var(--font-sm);
}
.action-copy strong {
  color: var(--color-gray-900);
  font-size: var(--font-md);
}
.action-copy span {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.error-line, .summary-line {
  overflow-wrap: anywhere;
  max-height: 4.5em;
  overflow-y: auto;
}
.error-line {
  color: var(--color-danger);
  font-size: var(--font-sm);
  margin-top: 8px;
}
.summary-line {
  font-size: var(--font-sm);
  margin-top: 8px;
}
.summary-line.ok { color: var(--color-success); }
.summary-line.warn { color: var(--color-warning); }

/* 预览差异高亮 */
.diff-row {
  background: var(--color-success-surface);
}
.diff-row:hover {
  background: color-mix(in srgb, var(--color-success-surface) 82%, var(--color-hover));
}
.diff-old {
  color: var(--color-gray-400);
  text-decoration: line-through;
}
.diff-new {
  color: var(--color-success-text);
  font-weight: 600;
}
</style>
