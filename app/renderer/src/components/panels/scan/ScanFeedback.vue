<script setup lang="ts">
import { computed, ref, watch } from "vue";
import AppIcon from "../../common/AppIcon.vue";
import { useToast } from "../../../composables/useToast";
import { formatScanReport } from "../../../scan-results";
import type { TuneResult } from "./scan-feedback";

const props = defineProps<{ result: TuneResult; page: number }>();
const emit = defineEmits<{ jump: [page: number]; close: [] }>();
const toast = useToast();
const details = ref(false);
const copying = ref(false);
const batch = ref(0);
const limit = 12;
const total = computed(() => props.result.markers?.length || 0);
const visibleMarkers = computed(() => props.result.markers?.slice(batch.value * limit, (batch.value + 1) * limit) || []);
watch(() => props.result, () => { batch.value = 0; details.value = false; });

async function copyReport() {
  if (copying.value) return;
  if (!props.result.report) {
    toast.info("暂无可复制的扫描结果");
    return;
  }
  copying.value = true;
  try {
    const text = formatScanReport(props.result.report);
    if (window.desktopAPI?.copyText) await window.desktopAPI.copyText(text);
    else if (navigator.clipboard?.writeText) await navigator.clipboard.writeText(text);
    else throw new Error("剪贴板不可用");
    toast.success("结果已复制");
  } catch {
    toast.error("复制失败，请检查剪贴板权限");
  } finally {
    copying.value = false;
  }
}
</script>

<template>
  <div class="trial" :class="{ missed: result.matched === false }">
    <div class="summary">
      <AppIcon :name="result.matched ? 'check' : 'info'" :size="15" />
      <strong class="truncate" role="status" :title="result.title">{{ result.title }}</strong>
      <button v-if="result.page && result.page !== page" type="button" @click="emit('jump', result.page)">回到第 {{ result.page }} 页</button>
      <button v-if="result.report" type="button" :disabled="copying" @click="copyReport">复制结果</button>
      <button v-if="result.lines.length" type="button" :aria-expanded="details" @click="details = !details">{{ details ? "收起详情" : "查看详情" }}</button>
      <button type="button" aria-label="关闭试扫结果" @click="emit('close')"><AppIcon name="close" :size="14" /></button>
    </div>
    <div v-if="total" class="markers">
      <div class="hit-pages">
        命中标记页
        <template v-for="(value, i) in visibleMarkers" :key="value">
          <span v-if="i">、</span><button :aria-label="`查看第 ${value} 页`" :aria-pressed="page === value"
            type="button" @click="emit('jump', value)">{{ value }}</button>
        </template>
      </div>
      <div v-if="total > limit" class="paginate">
        <button type="button" aria-label="上一组标记页" :disabled="!batch" @click="batch--"><AppIcon name="chevron-left" :size="13" /></button>
        {{ batch + 1 }}/{{ Math.ceil(total / limit) }}
        <button type="button" aria-label="下一组标记页" :disabled="(batch + 1) * limit >= total" @click="batch++"><AppIcon name="chevron-right" :size="13" /></button>
      </div>
    </div>
    <p v-if="!details && result.markers && !total">可先试一张包含标记的页面，检查识别方式和选区。</p>
    <div v-if="details" class="details selectable">
      <p v-for="line in result.lines" :key="line">{{ line }}</p>
    </div>
  </div>
</template>

<style scoped>
.trial {
  color: var(--color-success-text);
  background: var(--color-success-surface);
  border: 1px solid var(--color-success-border);
  border-radius: var(--radius);
  padding: 7px 9px;
  font-size: var(--font-sm);
  overflow: auto;
  max-height: 165px;
}
.trial.missed { color: var(--color-warning-text); background: var(--color-warning-surface); border-color: var(--color-warning-border); }
.summary, .markers, .paginate { display: flex; align-items: center; gap: 6px; }
.summary strong { margin-right: auto; min-width: 0; }
.summary button, .summary > svg, .paginate { flex-shrink: 0; }
button { color: inherit; padding: 2px 4px; font-size: inherit; vertical-align: middle; border-radius: 4px; }
button:hover:not(:disabled) { text-decoration: underline; }
button:disabled { opacity: .45; }
.summary button:last-child, .paginate button { display: inline-flex; align-items: center; }
.markers { margin-top: 3px; justify-content: space-between; }
.hit-pages { line-height: 1.8; }
.hit-pages button { color: var(--color-primary); padding: 0 3px; font-weight: 600; vertical-align: baseline; }
.hit-pages button[aria-pressed=true] { background: var(--color-primary); color: white; }
.details { padding-top: 5px; color: var(--color-text-secondary); line-height: 1.6; overflow-wrap: anywhere; }
p { margin: 3px 0 0; }
</style>
