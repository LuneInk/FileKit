<script setup lang="ts">
import { computed } from "vue";
import type { RenameRule, RenameRuleOf, RenameRulePatch } from "../../../env";
import { findRenameRule, inputPositiveInt, upsertRenameRule } from "../../../utils";
import AppSelect from "../../common/AppSelect.vue";

const props = defineProps<{ rules: RenameRule[] }>();
const emit = defineEmits<{ "update:rules": [rules: RenameRule[]] }>();
const defaults = { start: 1, step: 1, digits: 1, position: "后缀" } as const;
const rule = computed(() => findRenameRule(props.rules, "insert_number", defaults));
const enabled = computed(() => props.rules.some(item => item.type === "insert_number"));
const positions = [
  { label: "首位", value: "前缀" },
  { label: "末位", value: "后缀" },
];

function patch(values: RenameRulePatch<"insert_number">) {
  emit("update:rules", upsertRenameRule(props.rules, "insert_number", defaults, values));
}

function toggle(checked: boolean) {
  if (checked) patch({});
  else emit("update:rules", props.rules.filter(item => item.type !== "insert_number"));
}
</script>

<template>
  <details open class="rule-block">
    <summary>② 插入编号</summary>
    <label class="checkbox number-toggle">
      <input type="checkbox" :checked="enabled" @change="toggle(($event.target as HTMLInputElement).checked)" />
      启用编号
    </label>
    <div class="rule-grid four-col">
      <label for="rename-start" class="label-inline">初始值</label>
      <input id="rename-start" class="input input-sm" type="number" min="1" :value="rule.start"
        @input="patch({ start: inputPositiveInt(($event.target as HTMLInputElement).value) })" />
      <label for="rename-digits" class="label-inline">位数</label>
      <input id="rename-digits" class="input input-sm" type="number" min="1" max="255" :value="rule.digits"
        @input="patch({ digits: inputPositiveInt(($event.target as HTMLInputElement).value) })" />
      <label for="rename-step" class="label-inline">递增量</label>
      <input id="rename-step" class="input input-sm" type="number" min="1" :value="rule.step"
        @input="patch({ step: inputPositiveInt(($event.target as HTMLInputElement).value) })" />
      <span class="label-inline">位置</span>
      <AppSelect aria-label="编号位置" :model-value="rule.position" :options="positions"
        @update:model-value="patch({ position: $event as RenameRuleOf<'insert_number'>['position'] })" />
    </div>
  </details>
</template>

<style scoped>
.number-toggle {
  margin: var(--space-2) 0 0 var(--space-2);
}
</style>
