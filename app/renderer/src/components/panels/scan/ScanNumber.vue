<script setup lang="ts">
import { ref, watch } from "vue";
import { clamp } from "./scan-options";

const value = defineModel<number>({ required: true });
const props = withDefaults(defineProps<{ min: number; max: number; step?: number }>(), { step: 1 });
const input = ref<HTMLInputElement | null>(null);

// Do not clamp every partial keystroke. For example, a user entering "220"
// must be able to type "2", "22" and then "220" in a 72–300 DPI field.
function commit(event: Event) {
  const element = event.target as HTMLInputElement;
  const n = element.valueAsNumber;
  if (Number.isFinite(n)) value.value = clamp(props.step === 1 ? Math.floor(n) : n, props.min, props.max);
  element.value = String(value.value);
}
function update(event: Event) {
  const n = (event.target as HTMLInputElement).valueAsNumber;
  if (Number.isFinite(n) && n >= props.min && n <= props.max && (props.step !== 1 || Number.isInteger(n))) value.value = n;
}
watch(value, n => {
  if (input.value && document.activeElement !== input.value) input.value.value = String(n);
});
</script>

<template>
  <input ref="input" class="input" type="number" :min="min" :max="max" :step="step" :value="value"
    @input="update" @blur="commit" @keydown.enter.prevent="input?.blur()" />
</template>
