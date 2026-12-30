<script setup lang="ts">
import { computed } from "vue";
import AppSelect from "../../common/AppSelect.vue";
import ScanNumber from "./ScanNumber.vue";
import type { ScanDetectionMode } from "../../../env";
import { detectors, featurePresets, modeNames, performanceModes, recommendedDpi, type FeaturePreset, type ScanForm } from "./scan-options";

const o = defineModel<ScanForm>({ required: true });
const useMaximum = defineModel<boolean>("useMaximum", { required: true });
const props = defineProps<{
  hasReference: boolean; referenceActive: boolean; disabled: boolean; previewReady: boolean;
  referenceName: string; documentPage: number;
}>();
const emit = defineEmits<{ reference: []; draw: [] }>();
const modes: ScanDetectionMode[] = ["auto", "stamp", "qrcode", "feature"];
const d = computed(() => detectors(o.value));
const performanceHints = {
  smart: "按页数和可用内存安排并发。长文档有大面积红色区域时尝试 OpenCL。",
  eco: "使用 1 个识别线程，逐页处理，适合同时做其他工作。",
  performance: "最多使用 8 个识别线程。批量扫描时，大范围印章运算可使用 OpenCL。",
  custom: "自行选择多线程和 OpenCL。显卡不可用时自动改用 CPU。",
};
const presets = [
  { label: "自定义", value: "" },
  { label: "均衡", value: "balanced" },
  { label: "严格", value: "strict" },
  { label: "宽松", value: "loose" },
  { label: "高召回", value: "high_recall" },
];
const preset = computed(() => {
  const options = o.value;
  return Object.entries(featurePresets).find(([, settings]) =>
    Object.entries(settings).every(([key, value]) => options[key as keyof ScanForm] === value)
  )?.[0] ?? "";
});
function setPreset(name: FeaturePreset) {
  if (name) Object.assign(o.value, featurePresets[name]);
}
const retryOptions = computed(() => [
  { label: "关闭", value: 0 }, { label: "重试 1 次", value: 1 },
  ...(o.value.detection_mode === "auto" ? [] : [{ label: "重试 2 次", value: 2 }]),
]);
const markerMode = computed(() => o.value.exclude_marker_page ? "exclude" : o.value.marker_as_first_page ? "first" : "previous");
const markerModes = [
  { key: "first", label: "下一份开头", example: "1–2 / 3–5" },
  { key: "previous", label: "上一份末尾", example: "1–3 / 4–5" },
  { key: "exclude", label: "不输出标记页", example: "1–2 / 4–5" },
];
function setMode(mode: ScanDetectionMode) {
  if (mode === o.value.detection_mode) return;
  const wasRecommended = o.value.dpi === recommendedDpi[o.value.detection_mode];
  o.value.detection_mode = mode;
  if (wasRecommended) o.value.dpi = recommendedDpi[mode];
  if (mode === "feature" && !props.hasReference) emit("reference");
}
function setMarkerMode(key: string) {
  o.value.exclude_marker_page = key === "exclude";
  o.value.marker_as_first_page = key === "first";
}
const recognitionHint = computed(() => {
  if (o.value.detection_mode === "stamp") return "识别红色印章。正文也有盖章时，可限定印章位置。";
  if (o.value.detection_mode === "feature") return "使用图片或 PDF 参考页匹配版式。框选有辨识度的页眉或图案可减少误判。";
  if (o.value.detection_mode === "qrcode") return o.value.qrcode_no_decode
    ? "只判断有没有二维码，不读取内容。"
    : "识别可解码的二维码。填写关键词后，只保留内容匹配的页面。";
  if (!d.value.count) return "请至少勾选一种标记。";
  const conditions = [
    d.value.stamp && "印章",
    d.value.qr && (o.value.qrcode_text_contains.trim() && !o.value.qrcode_no_decode ? "符合内容筛选的二维码" : "二维码"),
    d.value.feature && (props.hasReference || d.value.needsReference) && "参考特征",
  ].filter(Boolean);
  const absent = d.value.feature && !props.hasReference && !d.value.needsReference;
  if (!d.value.all && d.value.qr && !o.value.qrcode_no_decode && o.value.qrcode_text_contains.trim() && conditions.length > 1) {
    return "关键词只筛选二维码，其他标记仍可单独触发拆分。";
  }
  if (conditions.length > 1 && d.value.all) return "仅标记同时包含" + conditions.join("和") + "的页面。";
  return "找到" + conditions.join("或") + "即标记。" + (absent ? "未添加参考，暂不检查特征。" :
    o.value.qrcode_skip_pages === 0 && d.value.qr && d.value.stamp ? "逐页检查，适合每份页数不固定的文档。" : "");
});
const skip = computed({
  get: () => o.value.qrcode_skip_pages > 0,
  set: yes => { o.value.qrcode_skip_pages = yes ? 1 : 0; },
});
const warnShort = computed({
  get: () => o.value.min_segment_pages > 0,
  set: yes => { o.value.min_segment_pages = yes ? 2 : 0; },
});
const canDrawOnDocument = computed(() => !props.hasReference && props.documentPage > 0 && o.value.detection_mode !== "feature");
const roiLabel = computed(() => {
  if (props.hasReference) return props.referenceName;
  if (canDrawOnDocument.value) return `源文件第 ${props.documentPage} 页`;
  if (!o.value.qrcode_use_roi) return d.value.needsReference ? "需参考文件" : "可框选固定位置";
  return "请先添加参考";
});
function onRegionChange(event: Event) {
  const input = event.target as HTMLInputElement;
  if (input.checked && (!o.value.reference_roi || !props.hasReference)) {
    // No transient writes to the scan form. Even a short-lived change can
    // invalidate a hand-edited review or trigger a workspace save.
    input.checked = o.value.qrcode_use_roi;
    if (canDrawOnDocument.value || props.previewReady) emit("draw");
    else emit("reference");
    return;
  }
  o.value.qrcode_use_roi = input.checked;
}
</script>

<template>
  <fieldset class="rules" aria-label="扫描参数分组" :disabled="disabled">
    <div class="heading">
      <strong>识别方式</strong>
      <span>找到标记页后分段</span>
    </div>
    <div class="choices modes" role="group" aria-label="识别方式">
      <button v-for="key in modes" :key="key" type="button" class="mode-chip"
        :aria-pressed="o.detection_mode === key" @click="setMode(key)">{{ modeNames[key] }}</button>
    </div>
    <div v-if="o.detection_mode === 'auto'" class="detectors">
      <label class="checkbox"><input v-model="o.auto_detect_stamp" type="checkbox" />印章</label>
      <label class="checkbox"><input v-model="o.auto_detect_qrcode" type="checkbox" />二维码</label>
      <label class="checkbox"><input v-model="o.auto_detect_feature" type="checkbox"
        @change="o.auto_detect_feature && !hasReference && emit('reference')" />参考特征</label>
      <AppSelect v-model="o.auto_match" min-width="0" class="logic" aria-label="组合方式" :disabled="disabled || d.count < 2"
        :options="[{ label: '任一命中', value: 'any' }, { label: '全部命中', value: 'all' }]" />
    </div>
    <p class="hint" :class="{ warning: !d.count || (o.detection_mode === 'auto' && !d.all && d.qr && !o.qrcode_no_decode && !!o.qrcode_text_contains.trim() && d.count > 1) }">
      {{ recognitionHint }}
    </p>
    <div v-if="d.qr && o.detection_mode === 'qrcode'" class="qr-filter">
      <label for="scan-qr-text">内容筛选</label>
      <input id="scan-qr-text" v-model="o.qrcode_text_contains" class="input" maxlength="200"
        :disabled="o.qrcode_no_decode" placeholder="包含关键词，可留空" />
    </div>
    <div class="reference">
      <label class="checkbox"><input :checked="o.qrcode_use_roi" type="checkbox" @change="onRegionChange" />局部识别</label>
      <span class="location" :title="roiLabel">{{ roiLabel }}</span>
      <button v-if="canDrawOnDocument" type="button" class="btn btn-sm btn-outline" @click="emit('draw')">框选位置</button>
      <button v-if="!referenceActive" type="button" class="btn btn-sm btn-outline" @click="emit('reference')">{{ hasReference ? '查看参考' : '添加参考' }}</button>
      <button v-if="hasReference" type="button" class="btn btn-sm btn-outline" :disabled="!previewReady"
        @click="emit('draw')">{{ o.reference_roi ? '调整选区' : '展开框选' }}</button>
    </div>
    <div v-if="o.qrcode_use_roi && (d.qr || d.stamp)" class="roi-options">
      <label class="checkbox"><input v-model="o.roi_strict" type="checkbox" />严格框选</label>
      <span>{{ o.roi_strict ? "只检测框内内容" : "印章与二维码向四周各扩展 45%，虚线为实际范围" }}</span>
    </div>
    <section class="marker-rule">
      <div class="heading"><strong>标记页位置</strong><span>例 · 共 5 页，第 3 页有标记</span></div>
      <div class="choices placement" role="group" aria-label="标记页位置">
        <button v-for="item in markerModes" :key="item.key" type="button" :aria-label="item.label" :aria-pressed="markerMode === item.key"
          @click="setMarkerMode(item.key)">
          <span>{{ item.label }}</span>
          <small>{{ item.example }}</small>
        </button>
      </div>
    </section>
    <details v-if="d.qr" class="advanced" :open="o.detection_mode === 'qrcode'">
      <summary>二维码设置 <span>{{ o.qrcode_precheck ? '定位预检' : '深度查找' }} · {{ o.qrcode_no_decode ? '仅查找位置' : o.qrcode_text_contains.trim() ? '已设置关键词' : '解码' }}</span></summary>
      <label class="checkbox check-row"><input v-model="o.qrcode_precheck" type="checkbox" />先定位二维码，再识别</label>
      <p class="hint">{{ o.qrcode_precheck ? "每页检查定位图案，普通正文省去多轮识别。二维码很小、模糊或残缺时可关闭。" : "逐页深度查找，适合难辨的二维码。长文档耗时会增加。" }}</p>
      <div v-if="o.detection_mode === 'auto'" class="qr-filter">
        <label for="scan-qr-text">内容筛选</label>
        <input id="scan-qr-text" v-model="o.qrcode_text_contains" class="input" maxlength="200" :disabled="o.qrcode_no_decode"
          placeholder="仅筛选二维码，可留空" />
      </div>
      <label class="checkbox check-row"><input v-model="o.qrcode_no_decode" type="checkbox" />仅检测二维码，不解码内容</label>
      <template v-if="!o.qrcode_no_decode">
        <div class="setting">
          <span>识别强度</span>
          <AppSelect v-model="o.qrcode_max_attempts" aria-label="二维码识别强度" min-width="0" :disabled="disabled"
            :options="[{label:'快速',value:12},{label:'标准',value:24},{label:'增强',value:72},{label:'极强',value:144}]" />
        </div>
        <div class="setting">
          <span>更换 DPI 重试</span>
          <AppSelect :model-value="Math.min(o.qrcode_dpi_retries, retryOptions.length - 1)" :options="retryOptions"
            :disabled="disabled" aria-label="二维码 DPI 重试次数" min-width="0" @update:model-value="o.qrcode_dpi_retries = Number($event)" />
        </div>
        <p class="hint">仅在有二维码候选或关键词未匹配时重试。{{ o.detection_mode === 'auto' ? '自动模式最多重试 1 次。' : '' }}</p>
      </template>
    </details>
    <details v-if="d.feature" class="advanced">
      <summary>特征匹配设置 <span>{{ presets.find(item => item.value === preset)?.label }}</span></summary>
      <div class="setting">
        <span>匹配预设</span>
        <AppSelect :model-value="preset" aria-label="特征匹配参数预设" min-width="0" :disabled="disabled"
          :options="presets.filter(item => !preset || item.value)" @update:model-value="setPreset($event as FeaturePreset)" />
      </div>
      <div class="features">
        <label>特征点数量<ScanNumber v-model="o.nfeatures" :min="100" :max="10000" /></label>
        <label>最小匹配数<ScanNumber v-model="o.min_matches" :min="1" :max="1000" /></label>
        <label>比例阈值<ScanNumber v-model="o.ratio" :min="0.1" :max="1" :step="0.01" /></label>
        <label>内点比例<ScanNumber v-model="o.min_inlier_ratio" :min="0.01" :max="1" :step="0.01" /></label>
        <label>重投影阈值 (px)<ScanNumber v-model="o.ransac_reproj_threshold" :min="0.1" :max="50" :step="0.1" /></label>
        <label class="checkbox"><input v-model="o.feature_strict" type="checkbox" />严格匹配校验</label>
      </div>
      <p class="hint">严格匹配会同时检查内点数、内点比例、覆盖范围和几何变换。建议先测试单页。</p>
    </details>
    <details class="advanced">
      <summary>跳页与异常提醒 <span>{{ skip ? `命中后跳 ${o.qrcode_skip_pages} 页` : '逐页检查' }}{{ warnShort || useMaximum ? ' · 已设提醒' : '' }}</span></summary>
      <div class="setting">
        <label class="checkbox"><input v-model="skip" type="checkbox" />命中后跳过</label>
        <div class="quantity"><ScanNumber v-model="o.qrcode_skip_pages" :min="1" :max="50" :disabled="!skip" aria-label="命中后跳过页数" />页</div>
      </div>
      <p v-if="skip" class="hint warning">跳过的页面仍会保留，但不会识别标记。文档长度不一时可能漏拆。</p>
      <div class="setting">
        <label class="checkbox"><input v-model="warnShort" type="checkbox" />疑似误拆提醒</label>
        <div class="quantity">少于<ScanNumber v-model="o.min_segment_pages" :min="1" :max="10000" :disabled="!warnShort" aria-label="疑似误拆分段页数下限" />页</div>
      </div>
      <div class="setting">
        <label class="checkbox"><input v-model="useMaximum" type="checkbox" />疑似漏检提醒</label>
        <div class="quantity">超过<ScanNumber v-model="o.max_segment_pages" :min="1" :max="10000" :disabled="!useMaximum" aria-label="疑似漏检分段页数上限" />页</div>
      </div>
      <p class="hint">只在复核时提示异常分段，保留原有页序和分段。</p>
    </details>
    <details class="advanced performance-options">
      <summary>分辨率与性能选项 <span>{{ o.dpi }} DPI · {{ performanceModes[o.performance_mode] }}</span></summary>
      <div class="choices performance-modes" role="group" aria-label="性能模式">
        <button v-for="(label, mode) in performanceModes" :key="mode" type="button"
          :aria-pressed="o.performance_mode === mode" @click="o.performance_mode = mode">{{ label }}</button>
      </div>
      <p class="hint">{{ performanceHints[o.performance_mode] }}</p>
      <div v-if="o.performance_mode === 'custom'" class="check-row">
        <label class="checkbox"><input v-model="o.enable_multithread" type="checkbox" />多线程处理</label>
        <label class="checkbox"><input v-model="o.enable_gpu" type="checkbox" />OpenCL 加速</label>
      </div>
      <div class="setting">
        <label for="scan-dpi">分辨率 (DPI)</label>
        <div class="quantity">
          <ScanNumber id="scan-dpi" v-model="o.dpi" :min="72" :max="300" />
          <button v-for="dpi in [180, 200, 220, 300]" :key="dpi" class="dpi" type="button" :aria-pressed="o.dpi === dpi" @click="o.dpi = dpi">{{ dpi }}</button>
        </div>
      </div>
      <p class="hint">当前方式建议 {{ recommendedDpi[o.detection_mode] }} DPI。仅影响识别速度与小码清晰度，不影响导出 PDF 画质。</p>
    </details>
  </fieldset>
</template>

<style scoped>
.rules { min-inline-size: 0; padding: 0; margin: 0; border: 0; color: var(--color-text-primary); font-size: var(--font-md); }
.heading, .setting, .reference, .detectors, .quantity, .roi-options, .qr-filter, .check-row {
  display: flex; align-items: center; gap: 10px; min-width: 0;
}
.heading, .setting { justify-content: space-between; }
.heading span, .hint, .location, .roi-options span, .advanced summary span {
  font-size: var(--font-sm);
  color: var(--color-text-secondary);
  font-weight: 400;
}
.heading { margin-bottom: 10px; }
.choices { display: grid; gap: 6px; }
.modes { grid-template-columns: repeat(4, minmax(0, 1fr)); }
.choices button {
  display: grid; justify-items: center; align-content: center; gap: 2px;
  background: var(--color-surface-subtle);
  color: var(--color-gray-700);
  font-size: var(--font-md);
  font-weight: 500;
  border: 1px solid var(--color-border);
  min-height: 34px;
  border-radius: var(--radius);
  padding: 6px;
  transition: background var(--transition), border-color var(--transition-fast);
}
.choices button:hover:not(:disabled) { border-color: var(--color-primary); }
.choices button[aria-pressed=true] {
  background: var(--color-primary-bg);
  color: var(--color-primary-dark);
  border-color: color-mix(in srgb, var(--color-primary) 66%, var(--color-border));
  font-weight: 600;
}
.choices small { font-size: var(--font-xs); font-weight: 400; font-variant-numeric: tabular-nums; opacity: .88; }
.choices button:disabled { opacity: .65; }
.detectors { flex-wrap: wrap; margin-top: 8px; gap: 8px 14px; }
.detectors .logic { margin-left: auto; width: 115px; }
.hint { margin: 6px 0; line-height: 1.52; }
.hint.warning { color: var(--color-warning-text); }
.reference { margin-top: 9px; flex-wrap: wrap; gap: 6px; }
.location { margin: 0 auto 0 3px; flex: 1; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.roi-options { margin-top: 8px; color: var(--color-text-primary); }
.roi-options .checkbox { white-space: nowrap; }
.marker-rule { border-top: 1px solid var(--color-border); padding: 13px 0; margin-top: 12px; }
.placement { grid-template-columns: repeat(3, minmax(0,1fr)); }
.performance-modes { grid-template-columns: repeat(4, minmax(0,1fr)); }
.placement button { min-height: 48px; }
.advanced { border-top: 1px solid var(--color-border); }
.advanced summary {
  list-style: none;
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 10px 2px;
  font-weight: 500;
  cursor: pointer;
  user-select: none;
}
.advanced summary::-webkit-details-marker { display: none; }
.advanced summary::before {
  content: "";
  width: 6px;
  height: 6px;
  flex-shrink: 0;
  border-right: 1.6px solid var(--color-gray-500);
  border-bottom: 1.6px solid var(--color-gray-500);
  transform: translateX(-1px) rotate(-45deg);
  transition: transform var(--transition-fast), border-color var(--transition-fast);
}
.advanced[open] > summary::before {
  transform: translateY(-1px) rotate(45deg);
}
.advanced summary span {
  margin-left: auto;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.advanced summary:hover { color: var(--color-primary); }
.advanced summary:hover::before { border-color: var(--color-primary); }
.advanced[open] { padding-bottom: 5px; }
.setting { min-height: 40px; }
.setting > .app-select { width: 148px; }
.features { display: grid; grid-template-columns: repeat(2,minmax(0,1fr)); font-size: var(--font-sm); gap: 8px 14px; margin-top: 8px; }
.features label { min-width: 0; display: flex; align-items: center; justify-content: space-between; gap: 4px; }
.check-row { gap: 16px; padding: 8px 0; }
.quantity { gap: 6px; font-size: var(--font-sm); color: var(--color-text-secondary); }
.quantity :deep(.input), .features :deep(.input) { width: 78px; min-width: 0; padding: 6px 4px 6px 8px; }
.dpi { color: var(--color-text-secondary); padding: 4px; font-size: 12px; border-radius: var(--radius-sm); }
.dpi:hover, .dpi[aria-pressed=true] { color: var(--color-primary); background: var(--color-primary-bg); }
.qr-filter { padding-top: 6px; }
.qr-filter .input { flex: 1; min-width: 0; }
</style>
