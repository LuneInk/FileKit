<script setup lang="ts">
import { computed } from "vue";
import type { RenameRule } from "../../../env";
import { findRenameRule, upsertRenameRule } from "../../../utils";
import NumberRuleFields from "./NumberRuleFields.vue";

const props = defineProps<{ rules: RenameRule[] }>();
const emit = defineEmits<{ "update:rules": [rules: RenameRule[]] }>();
const uniformName = computed(() => findRenameRule(props.rules, "uniform_name", { base_name: "" }));

function updateBaseName(name: string) {
  emit("update:rules", upsertRenameRule(props.rules, "uniform_name", { base_name: "" }, { base_name: name }));
}
</script>

<template>
  <div class="rules-tab rename-tab-rules">
    <fieldset class="rules-group">
      <legend>规则列表</legend>
      <details open class="rule-block">
        <summary>① 统一名称</summary>
        <div class="rule-grid uniform-grid">
          <input class="input" placeholder="请输入公共文件名" aria-label="统一名称"
            :value="uniformName.base_name" @input="updateBaseName(($event.target as HTMLInputElement).value)" />
        </div>
      </details>
      <NumberRuleFields :rules="rules" @update:rules="emit('update:rules', $event)" />
    </fieldset>
  </div>
</template>

<style scoped>
.rule-grid.uniform-grid {
  grid-template-columns: 1fr;
}
</style>
