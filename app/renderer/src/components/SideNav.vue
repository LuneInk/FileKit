<script setup lang="ts">
import { computed } from "vue";
import NavIcon from "./common/NavIcon.vue";
import { topItems, bottomItems, type PanelKey } from "../platform/navigation";
import type { ThemeMode } from "../composables/useTheme";

const props = withDefaults(
  defineProps<{
    active: PanelKey;
    collapsed?: boolean;
    activeTaskCount?: number;
    retryTaskCount?: number;
    updateVersion?: string;
    themeMode?: ThemeMode;
    themeLabel?: string;
  }>(),
  {
    collapsed: false,
    activeTaskCount: 0,
    retryTaskCount: 0,
    themeMode: "system",
    themeLabel: "自动",
  },
);
const emit = defineEmits<{
  navigate: [key: PanelKey];
  "update:collapsed": [value: boolean];
  "cycle-theme": [];
}>();

const activeIndex = computed(() => topItems.findIndex((item) => item.key === props.active));
const themeIcon = computed<"sun" | "moon" | "monitor">(() =>
  props.themeMode === "light" ? "sun" : props.themeMode === "dark" ? "moon" : "monitor",
);
const taskBadgeCount = computed(() => (props.activeTaskCount > 0 ? props.activeTaskCount : props.retryTaskCount));
const taskBadgeKind = computed<"active" | "retry" | "">(() =>
  props.activeTaskCount > 0 ? "active" : props.retryTaskCount > 0 ? "retry" : "",
);
</script>

<template>
  <aside class="side-nav" :class="{ collapsed }">
    <nav id="primary-navigation" class="nav-list nav-top" aria-label="功能导航">
      <span
        class="nav-current"
        aria-hidden="true"
        :style="{ '--nav-index': Math.max(0, activeIndex), opacity: activeIndex < 0 ? 0 : 1 }"
      />
      <button
        v-for="item in topItems"
        :key="item.key"
        class="nav-btn"
        :class="{ active: active === item.key }"
        :aria-current="active === item.key ? 'page' : undefined"
        :aria-label="item.label"
        :title="collapsed ? item.label : undefined"
        @click="emit('navigate', item.key)"
      >
        <span class="nav-icon">
          <NavIcon :name="item.icon" :size="20" :active="active === item.key" />
          <span
            v-if="item.key === 'tasks' && taskBadgeCount > 0"
            class="nav-badge"
            :class="`badge-${taskBadgeKind}`"
            :title="activeTaskCount > 0 ? `${activeTaskCount} 个进行中任务` : `${retryTaskCount} 个待续做任务`"
          >
            {{ taskBadgeCount > 99 ? "99+" : taskBadgeCount }}
          </span>
        </span>
        <span class="nav-label">{{ item.label }}</span>
      </button>
    </nav>

    <div class="spacer" />

    <nav class="nav-list nav-bottom" aria-label="设置导航">
      <button
        class="nav-btn"
        type="button"
        :aria-label="`切换主题（当前：${themeLabel}）`"
        :title="`主题：${themeLabel}（点击切换）`"
        @click="emit('cycle-theme')"
      >
        <span class="nav-icon">
          <Transition name="theme-swap" mode="out-in">
            <NavIcon :key="themeIcon" :name="themeIcon" :size="20" />
          </Transition>
        </span>
        <span class="nav-label">{{ themeLabel }}</span>
      </button>
      <button
        v-for="item in bottomItems"
        :key="item.key"
        class="nav-btn"
        :class="{ active: active === item.key }"
        :aria-current="active === item.key ? 'page' : undefined"
        :aria-label="item.label"
        :title="updateVersion ? '查看 FileKit v' + updateVersion : collapsed ? item.label : undefined"
        :aria-description="updateVersion ? '有新版本 ' + updateVersion + '，点击查看更新' : undefined"
        @click="emit('navigate', item.key)"
      >
        <span class="nav-icon">
          <NavIcon :name="item.icon" :size="20" :active="active === item.key" />
          <span v-if="updateVersion" class="update-dot" aria-hidden="true" />
        </span>
        <span class="nav-label">{{ item.label }}</span>
      </button>
    </nav>

    <button
      class="nav-toggle"
      type="button"
      :aria-label="collapsed ? '展开导航栏' : '收起导航栏'"
      :title="collapsed ? '展开导航栏' : '收起导航栏'"
      :aria-expanded="!collapsed"
      aria-controls="primary-navigation"
      @click="emit('update:collapsed', !collapsed)"
    >
      <NavIcon name="sidebar-toggle" :size="16" :collapsed="collapsed" />
      <span>收起</span>
    </button>
  </aside>
</template>

<style scoped>
.side-nav {
  --nav-item-height: 60px;
  --nav-step: 66px;
  grid-area: side;
  display: flex;
  flex-direction: column;
  background: var(--chrome-bg);
  border-right: 1px solid var(--chrome-border);
  padding: 10px 6px 8px;
  min-width: 0;
  z-index: 2;
}
.side-nav.collapsed {
  --nav-item-height: 44px;
  --nav-step: 50px;
}
.nav-toggle {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 5px;
  width: 100%;
  height: 30px;
  flex-shrink: 0;
  margin-top: 6px;
  border-radius: var(--radius);
  color: var(--color-text-secondary);
  font-size: 11px;
  transition: background-color var(--transition-fast), color var(--transition-fast);
}
.nav-toggle:hover {
  background: var(--color-hover);
  color: var(--color-gray-900);
}
.nav-toggle span {
  max-width: 28px;
  overflow: hidden;
  white-space: nowrap;
  opacity: 1;
  transition: max-width var(--motion-settle) var(--motion-out), opacity 110ms ease;
}
.collapsed .nav-toggle {
  gap: 0;
}
.collapsed .nav-toggle span {
  max-width: 0;
  opacity: 0;
}
.spacer {
  flex: 1;
}
.nav-list {
  position: relative;
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.nav-current {
  position: absolute;
  inset: 0 0 auto;
  height: var(--nav-item-height);
  transform: translateY(calc(var(--nav-index) * var(--nav-step)));
  border-radius: var(--radius);
  background: var(--color-primary-bg);
  border: 1px solid var(--color-info-border);
  pointer-events: none;
  transition: transform var(--motion-settle) var(--motion-out), height var(--motion-settle) var(--motion-out), opacity var(--transition-fast);
}
.nav-current::before {
  content: "";
  position: absolute;
  left: -1px;
  top: calc(50% - 10px);
  width: 3px;
  height: 20px;
  border-radius: 0 3px 3px 0;
  background: var(--color-primary);
}
.nav-top .nav-btn.active {
  background: transparent;
  border-color: transparent;
}
.nav-top .nav-btn.active::before {
  display: none;
}
.nav-btn {
  position: relative;
  display: flex;
  align-items: center;
  flex-direction: column;
  justify-content: center;
  gap: 5px;
  height: var(--nav-item-height);
  min-height: 0;
  padding: 6px 2px;
  border-radius: var(--radius);
  border: 1px solid transparent;
  background: transparent;
  color: var(--color-gray-600);
  font-size: var(--font-sm);
  font-weight: 500;
  text-align: center;
  transition:
    background-color var(--transition-fast),
    border-color var(--transition-fast),
    color var(--transition-fast),
    height var(--motion-settle) var(--motion-out),
    gap var(--motion-settle) var(--motion-out);
}
.nav-btn:hover {
  background: var(--color-hover);
  color: var(--color-gray-900);
}
.nav-btn.active {
  background: var(--color-primary-bg);
  color: var(--color-primary-dark);
  border-color: var(--color-info-border);
  font-weight: 600;
}
.nav-btn.active::before {
  content: "";
  position: absolute;
  left: -1px;
  top: 50%;
  transform: translateY(-50%);
  width: 3px;
  height: 20px;
  border-radius: 0 3px 3px 0;
  background: var(--color-primary);
}
.nav-icon {
  position: relative;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 24px;
  height: 24px;
  flex-shrink: 0;
}
.update-dot {
  position: absolute;
  top: -1px;
  right: -2px;
  width: 8px;
  height: 8px;
  border-radius: 50%;
  background: var(--color-primary);
  box-shadow: 0 0 0 2px var(--color-surface);
}
.nav-badge {
  position: absolute;
  top: -5px;
  right: -9px;
  min-width: 16px;
  height: 16px;
  padding: 0 4px;
  border-radius: 999px;
  font-size: 10px;
  font-weight: 700;
  line-height: 16px;
  text-align: center;
  font-variant-numeric: tabular-nums;
}
.badge-active {
  background: var(--color-primary);
  color: #ffffff;
}
.badge-retry {
  background: var(--color-warning);
  color: #ffffff;
}
.nav-label {
  font-size: 11px;
  line-height: 1.3;
  white-space: nowrap;
  overflow: hidden;
  max-height: 20px;
  flex-shrink: 0;
  opacity: 1;
  transition: max-height var(--motion-settle) var(--motion-out), opacity 110ms ease;
}
.collapsed .nav-btn {
  gap: 0;
}
.collapsed .nav-label {
  max-height: 0;
  opacity: 0;
}
.theme-swap-enter-active,
.theme-swap-leave-active {
  transition: opacity 120ms ease, transform 160ms cubic-bezier(0.22, 1, 0.36, 1);
}
.theme-swap-enter-from {
  opacity: 0;
  transform: rotate(-32deg) scale(0.84);
}
.theme-swap-leave-to {
  opacity: 0;
  transform: rotate(32deg) scale(0.84);
}
</style>
