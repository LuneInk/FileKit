<script setup lang="ts">
import { computed } from "vue";
import type { ScanMarkerHit } from "../../../env";
import { markerBox } from "../../../scan-review";

const props = defineProps<{ hits?: ScanMarkerHit[]; enlarged?: boolean }>();
const boxes = computed(() => (props.hits || []).flatMap(hit => {
  const style = markerBox(hit);
  return style ? [{ kind: hit.kind, style }] : [];
}));
</script>

<template>
  <span
    v-for="box in boxes"
    :key="box.kind"
    class="hit-box"
    :data-kind="box.kind"
    :class="{ enlarged }"
    :style="box.style"
    aria-hidden="true"
  />
</template>

<style scoped>
.hit-box {
  pointer-events: none;
  position: absolute;
  border: 1px solid #1461ea;
  border-radius: 2px;
  box-shadow: 0 0 0 1px rgba(255, 255, 255, 0.9);
}
.hit-box[data-kind="stamp"] { border-color: #087e54; }
.hit-box[data-kind="feature"] { border-color: #7034be; }
.hit-box.enlarged { border-width: 2px; }
</style>
