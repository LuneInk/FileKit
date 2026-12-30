<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, ref, watch } from "vue";
import { dialogState, resolveDialog } from "../../composables/useAppDialog";
import AppIcon from "./AppIcon.vue";

const overlayRef = ref<HTMLDivElement | null>(null);
const cancelBtnRef = ref<HTMLButtonElement | null>(null);
const confirmBtnRef = ref<HTMLButtonElement | null>(null);

const dialogIconName = computed<"info" | "success" | "warning">(() => {
  if (dialogState.kind === "success") return "success";
  if (dialogState.kind === "danger" || dialogState.kind === "warning") return "warning";
  return "info";
});

const titleId = "app-dialog-title";

const parsedMessage = computed(() => {
  const lines = String(dialogState.message || "")
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);
  const intro: string[] = [];
  const details: { label: string; value: string }[] = [];
  for (const line of lines) {
    const match = line.match(/^([^：:]{1,12})[：:]\s*(.+)$/);
    if (match) {
      details.push({ label: match[1], value: match[2] });
    } else {
      intro.push(line);
    }
  }
  return { intro, details };
});

let previouslyFocused: HTMLElement | null = null;

function getFocusable(): HTMLElement[] {
  const root = overlayRef.value;
  if (!root) return [];
  return Array.from(
    root.querySelectorAll<HTMLElement>(
      'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])',
    ),
  ).filter((el) => el.offsetParent !== null || el === document.activeElement);
}

function rootContains(el: HTMLElement | null): boolean {
  if (!el) return false;
  return overlayRef.value?.contains(el) ?? false;
}

function onKeydown(event: KeyboardEvent) {
  if (!dialogState.open) return;
  if (event.key === "Escape") {
    event.preventDefault();
    event.stopPropagation();
    resolveDialog(false);
    return;
  }
  if (event.key !== "Tab") return;
  const focusables = getFocusable();
  if (!focusables.length) return;
  const first = focusables[0];
  const last = focusables[focusables.length - 1];
  const active = document.activeElement as HTMLElement | null;
  if (event.shiftKey) {
    if (active === first || !rootContains(active)) {
      event.preventDefault();
      last?.focus();
    }
  } else {
    if (active === last || !rootContains(active)) {
      event.preventDefault();
      first?.focus();
    }
  }
}

watch(
  () => dialogState.open,
  async (open) => {
    if (open) {
      previouslyFocused = document.activeElement as HTMLElement | null;
      window.addEventListener("keydown", onKeydown, true);
      await nextTick();
      const preferCancel =
        dialogState.showCancel && (dialogState.kind === "warning" || dialogState.kind === "danger");
      if (preferCancel && cancelBtnRef.value) cancelBtnRef.value.focus();
      else confirmBtnRef.value?.focus();
    } else {
      window.removeEventListener("keydown", onKeydown, true);
      const restore = previouslyFocused;
      previouslyFocused = null;
      await nextTick();
      if (restore?.isConnected) restore.focus();
    }
  },
);

onBeforeUnmount(() => {
  window.removeEventListener("keydown", onKeydown, true);
  previouslyFocused = null;
});
</script>

<template>
  <Teleport to="body">
    <Transition name="dialog-fade">
      <div
        v-if="dialogState.open"
        ref="overlayRef"
        class="dialog-overlay"
        role="dialog"
        aria-modal="true"
        :aria-labelledby="titleId"
        tabindex="-1"
      >
        <div class="dialog-backdrop" @click="resolveDialog(false)" />
        <div class="dialog-card glass-card" :class="`dialog-${dialogState.kind}`">
          <div class="dialog-icon">
            <AppIcon :name="dialogIconName" :size="20" />
          </div>
          <div class="dialog-content">
            <h3 :id="titleId">{{ dialogState.title }}</h3>
            <div class="dialog-message">
              <p v-for="line in parsedMessage.intro" :key="line" class="dialog-message-line">{{ line }}</p>
              <div v-if="parsedMessage.details.length" class="dialog-details">
                <div v-for="item in parsedMessage.details" :key="`${item.label}-${item.value}`" class="dialog-detail-row">
                  <span class="dialog-detail-label">{{ item.label }}</span>
                  <span class="dialog-detail-value">{{ item.value }}</span>
                </div>
              </div>
            </div>
            <div class="dialog-actions">
              <button v-if="dialogState.showCancel" ref="cancelBtnRef" class="btn btn-outline" @click="resolveDialog(false)">{{ dialogState.cancelText }}</button>
              <button
                ref="confirmBtnRef"
                class="btn"
                :class="dialogState.kind === 'danger' ? 'btn-danger' : dialogState.kind === 'success' ? 'btn-success' : 'btn-primary'"
                @click="resolveDialog(true)"
              >{{ dialogState.confirmText }}</button>
            </div>
          </div>
        </div>
      </div>
    </Transition>
  </Teleport>
</template>

<style scoped>
.dialog-overlay {
  position: fixed;
  inset: 0;
  z-index: 2000;
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 24px;
  transition: opacity 180ms ease;
}
.dialog-backdrop {
  position: absolute;
  inset: 0;
  background: var(--overlay-backdrop);
  backdrop-filter: blur(6px);
  -webkit-backdrop-filter: blur(6px);
  transition: opacity 150ms ease;
}
.dialog-card {
  position: relative;
  width: min(460px, calc(100vw - 48px));
  display: grid;
  max-height: calc(100vh - 48px);
  overflow: hidden;
  grid-template-columns: 40px minmax(0, 1fr);
  gap: 14px;
  padding: 20px;
  border-radius: var(--radius-xl);
  background: var(--glass-float-bg);
  backdrop-filter: blur(var(--glass-blur)) var(--glass-saturate);
  -webkit-backdrop-filter: blur(var(--glass-blur)) var(--glass-saturate);
  border: 1px solid var(--glass-float-border);
  box-shadow: var(--glass-float-shadow);
  transition: transform 160ms var(--motion-out), opacity 140ms ease;
}
.dialog-icon {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 36px;
  height: 36px;
  border-radius: 999px;
  background: var(--color-primary-bg);
  color: var(--color-primary);
}
.dialog-success .dialog-icon { background: var(--color-success-bg); color: var(--color-success); }
.dialog-warning .dialog-icon { background: var(--color-warning-bg); color: var(--color-warning); }
.dialog-danger .dialog-icon { background: var(--color-danger-bg); color: var(--color-danger); }
.dialog-content { display: flex; flex-direction: column; min-height: 0; }
.dialog-content h3 {
  margin: 0;
  color: var(--color-gray-900);
  font-size: var(--font-lg);
  line-height: 1.35;
}
.dialog-message {
  margin-top: 8px;
  overflow: auto;
  min-height: 0;
  padding-right: 4px;
  user-select: text;
}
.dialog-message-line {
  margin: 0;
  color: var(--color-text-secondary);
  font-size: var(--font-md);
  line-height: 1.6;
}
.dialog-message-line + .dialog-message-line {
  margin-top: 6px;
}
.dialog-details {
  display: grid;
  gap: 7px;
  margin-top: 12px;
  padding: 10px 12px;
  border: 1px solid var(--color-border);
  border-radius: var(--radius);
  background: var(--color-surface-subtle);
}
.dialog-detail-row {
  display: grid;
  grid-template-columns: 92px minmax(0, 1fr);
  gap: 10px;
  align-items: baseline;
  font-size: var(--font-md);
}
.dialog-detail-label {
  color: var(--color-text-secondary);
  white-space: nowrap;
}
.dialog-detail-value {
  color: var(--color-gray-900);
  font-weight: 600;
  word-break: break-word;
}
.dialog-actions {
  display: flex;
  justify-content: flex-end;
  gap: 8px;
  margin-top: 18px;
  flex-shrink: 0;
}
.dialog-fade-enter-from,
.dialog-fade-leave-to { opacity: 0; }
.dialog-fade-enter-active { transition-duration: 160ms; }
.dialog-fade-leave-active .dialog-card { transition-duration: 120ms; }
.dialog-fade-enter-from .dialog-backdrop,
.dialog-fade-leave-to .dialog-backdrop { opacity: 0; }
.dialog-fade-enter-from .dialog-card,
.dialog-fade-leave-to .dialog-card {
  opacity: 0;
  transform: scale(0.98);
}
</style>
