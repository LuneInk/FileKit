<script setup lang="ts">
export type NavIconName =
  | "workbench"
  | "scan_split"
  | "pdf_split"
  | "rename"
  | "tasks"
  | "settings"
  | "sun"
  | "moon"
  | "monitor"
  | "sidebar-toggle";

withDefaults(
  defineProps<{
    name: NavIconName;
    size?: number;
    active?: boolean;
    collapsed?: boolean;
  }>(),
  {
    size: 20,
    active: false,
    collapsed: false,
  },
);
</script>

<template>
  <svg
    class="nav-svg"
    :class="[`icon-${name}`, { 'is-active': active, 'is-collapsed': collapsed }]"
    :width="size"
    :height="size"
    viewBox="0 0 24 24"
    fill="none"
    stroke="currentColor"
    stroke-width="1.8"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
    focusable="false"
  >
    <!-- PDF 工作台：多页排版卡片，悬停时右上页轻抬归位 -->
    <template v-if="name === 'workbench'">
      <rect class="wb-fill wb-tile-a" x="3.5" y="3.5" width="7" height="8.5" rx="1.8" />
      <rect class="wb-fill wb-tile-b" x="3.5" y="14.5" width="7" height="6" rx="1.6" />
      <rect class="wb-fill wb-tile-c" x="13.5" y="12.5" width="7" height="8" rx="1.8" />
      <g class="wb-card-float">
        <rect class="wb-fill-accent" x="13.5" y="3.5" width="7" height="6.5" rx="1.6" />
        <path d="M15.8 6.75h2.4" stroke-width="1.6" />
      </g>
    </template>

    <!-- 扫描拆分：四角取景框 + 文档轮廓 + 上下扫过的激光线 -->
    <template v-else-if="name === 'scan_split'">
      <g class="scan-corners">
        <path d="M4 8V5.5A1.5 1.5 0 0 1 5.5 4H8" />
        <path d="M16 4h2.5A1.5 1.5 0 0 1 20 5.5V8" />
        <path d="M20 16v2.5a1.5 1.5 0 0 1-1.5 1.5H16" />
        <path d="M8 20H5.5A1.5 1.5 0 0 1 4 18.5V16" />
      </g>
      <rect class="scan-doc" x="8" y="7" width="8" height="10" rx="1.4" stroke-width="1.5" />
      <line class="scan-beam" x1="5.2" y1="12" x2="18.8" y2="12" stroke-width="1.9" />
    </template>

    <!-- 普通拆分：上下半页沿虚线切口分开 -->
    <template v-else-if="name === 'pdf_split'">
      <g class="split-top">
        <path class="split-fill" d="M6.5 9.5V5.2A1.7 1.7 0 0 1 8.2 3.5h5.3L17.5 7.5v2" />
        <path d="M13.5 3.5v4h4" />
      </g>
      <line class="split-cut" x1="3.8" y1="12" x2="20.2" y2="12" stroke-dasharray="2.4 2.4" stroke-width="1.7" />
      <g class="split-bottom">
        <path class="split-fill" d="M6.5 14.5v4.3a1.7 1.7 0 0 0 1.7 1.7h7.6a1.7 1.7 0 0 0 1.7-1.7v-4.3" />
        <path d="M9.5 17.3h5" stroke-width="1.6" />
      </g>
    </template>

    <!-- 批量重命名：文件名标签 + 书写笔尖轻摆改写 -->
    <template v-else-if="name === 'rename'">
      <path class="rename-frame" d="M11 5.5H5.8A2.3 2.3 0 0 0 3.5 7.8v8.4a2.3 2.3 0 0 0 2.3 2.3h12.4a2.3 2.3 0 0 0 2.3-2.3V14" />
      <path class="rename-line" d="M6.8 14.8h4.4" />
      <path class="rename-line-short" d="M6.8 10.6h2.8" />
      <g class="rename-pen">
        <path class="rename-pen-fill" d="M18.6 3.7a1.85 1.85 0 0 1 2.6 2.6L14.5 13l-3.3.7.7-3.3 6.7-6.7z" />
      </g>
    </template>

    <!-- 任务中心：队列清单 + 勾选绘制 + 进度条推进 -->
    <template v-else-if="name === 'tasks'">
      <rect class="tasks-fill" x="4.5" y="3.5" width="15" height="17" rx="2.5" />
      <path class="tasks-check" d="m8 9.2 1.3 1.3 2.5-2.6" />
      <line class="tasks-bar-top" x1="13.8" y1="9.2" x2="16.5" y2="9.2" />
      <circle cx="9.2" cy="15" r="1" fill="currentColor" stroke="none" />
      <line class="tasks-bar-bg" x1="12.2" y1="15" x2="16.5" y2="15" opacity="0.32" />
      <line class="tasks-bar-fill" x1="12.2" y1="15" x2="16.5" y2="15" />
    </template>

    <!-- 设置：精密 8 齿齿轮，悬停顺滑旋转一格 -->
    <template v-else-if="name === 'settings'">
      <g class="gear-wheel">
        <path
          class="gear-fill"
          d="M12 15.2a3.2 3.2 0 1 0 0-6.4 3.2 3.2 0 0 0 0 6.4z"
        />
        <path
          d="M19.1 14.8a1.55 1.55 0 0 0 .31 1.71l.05.05a1.85 1.85 0 1 1-2.62 2.62l-.05-.05a1.55 1.55 0 0 0-1.71-.31 1.55 1.55 0 0 0-.94 1.42V20.5a1.85 1.85 0 1 1-3.7 0v-.08a1.55 1.55 0 0 0-.94-1.42 1.55 1.55 0 0 0-1.71.31l-.05.05a1.85 1.85 0 1 1-2.62-2.62l.05-.05a1.55 1.55 0 0 0 .31-1.71 1.55 1.55 0 0 0-1.42-.94H3.5a1.85 1.85 0 1 1 0-3.7h.08a1.55 1.55 0 0 0 1.42-.94 1.55 1.55 0 0 0-.31-1.71l-.05-.05a1.85 1.85 0 1 1 2.62-2.62l.05.05a1.55 1.55 0 0 0 1.71.31h.06a1.55 1.55 0 0 0 .88-1.42V3.5a1.85 1.85 0 1 1 3.7 0v.08a1.55 1.55 0 0 0 .94 1.42 1.55 1.55 0 0 0 1.71-.31l.05-.05a1.85 1.85 0 1 1 2.62 2.62l-.05.05a1.55 1.55 0 0 0-.31 1.71v.06a1.55 1.55 0 0 0 1.42.88h.08a1.85 1.85 0 1 1 0 3.7h-.08a1.55 1.55 0 0 0-1.42.94z"
        />
      </g>
    </template>

    <!-- 浅色主题：太阳光晕旋转舒展 -->
    <template v-else-if="name === 'sun'">
      <circle class="sun-core" cx="12" cy="12" r="3.8" />
      <g class="sun-rays">
        <path d="M12 2.8v2M12 19.2v2M5.5 5.5l1.4 1.4M17.1 17.1l1.4 1.4M2.8 12h2M19.2 12h2M5.5 18.5l1.4-1.4M17.1 6.9l1.4-1.4" />
      </g>
    </template>

    <!-- 深色主题：弯月轻摇 + 星光闪烁 -->
    <template v-else-if="name === 'moon'">
      <path class="moon-body" d="M19.5 13.8A7.6 7.6 0 0 1 10.2 4.5a7.6 7.6 0 1 0 9.3 9.3z" />
      <path class="moon-star" d="M17.8 4.8v2.6M16.5 6.1h2.6" stroke-width="1.6" />
    </template>

    <!-- 跟随系统主题：显示器 + 明暗半圆对比 -->
    <template v-else-if="name === 'monitor'">
      <rect x="3" y="4" width="18" height="13" rx="2.2" />
      <path d="M8.5 20.5h7M12 17v3.5" />
      <g class="monitor-contrast">
        <circle cx="12" cy="10.5" r="3.1" stroke-width="1.5" />
        <path d="M12 7.4a3.1 3.1 0 0 1 0 6.2z" fill="currentColor" stroke="none" />
      </g>
    </template>

    <!-- 侧栏收起/展开：布局框 + 方向箭头 -->
    <template v-else>
      <rect x="3.5" y="4.5" width="17" height="15" rx="2.2" />
      <line x1="9.5" y1="4.5" x2="9.5" y2="19.5" />
      <path class="toggle-arrow" d="m15.5 9.5-2.5 2.5 2.5 2.5" />
    </template>
  </svg>
</template>

<style>
.nav-svg {
  display: block;
  flex-shrink: 0;
  overflow: visible;
}

/* 激活态轻盈双色调底色 */
.nav-svg.is-active .wb-fill,
.nav-svg.is-active .wb-fill-accent,
.nav-svg.is-active .split-fill,
.nav-svg.is-active .tasks-fill,
.nav-svg.is-active .gear-fill,
.nav-svg.is-active .rename-pen-fill {
  fill: currentColor;
  fill-opacity: 0.14;
}
.nav-svg.is-active .scan-doc {
  fill: currentColor;
  fill-opacity: 0.12;
}
.nav-svg .sun-core,
.nav-svg .moon-body {
  fill: currentColor;
  fill-opacity: 0.1;
}

/* ===== 1. PDF 工作台：右上卡片轻抬滑入 ===== */
.nav-svg .wb-card-float {
  transform-box: fill-box;
  transform-origin: center;
  transition: transform 260ms cubic-bezier(0.22, 1, 0.36, 1);
}
.nav-svg .wb-tile-a,
.nav-svg .wb-tile-b,
.nav-svg .wb-tile-c {
  transition: transform 240ms cubic-bezier(0.22, 1, 0.36, 1);
}
.nav-svg.icon-workbench.is-active .wb-card-float {
  transform: translate(0.7px, -0.7px) rotate(3deg);
}
.nav-btn:hover .nav-svg.icon-workbench .wb-card-float {
  transform: translate(1.4px, -1.4px) rotate(7deg);
}
.nav-btn:hover .nav-svg.icon-workbench .wb-tile-b {
  transform: translateY(0.6px);
}
.nav-btn:hover .nav-svg.icon-workbench .wb-tile-c {
  transform: translate(0.5px, 0.6px);
}

/* ===== 2. 扫描拆分：激光扫描线扫过 + 取景框微张 ===== */
.nav-svg .scan-corners {
  transform-box: fill-box;
  transform-origin: center;
  transition: transform 240ms cubic-bezier(0.22, 1, 0.36, 1);
}
.nav-svg .scan-beam {
  transform-box: fill-box;
  transform-origin: center;
}
.nav-btn:hover .nav-svg.icon-scan_split .scan-corners {
  transform: scale(1.07);
}
.nav-svg.icon-scan_split.is-active .scan-beam {
  animation: navScanActive 600ms cubic-bezier(0.45, 0, 0.55, 1) 1;
}
.nav-btn:hover .nav-svg.icon-scan_split .scan-beam {
  animation: navScanHover 700ms cubic-bezier(0.45, 0, 0.55, 1) 1;
}
@keyframes navScanActive {
  0% { transform: translateY(0); }
  32% { transform: translateY(-4px); }
  72% { transform: translateY(4px); }
  100% { transform: translateY(0); }
}
@keyframes navScanHover {
  0% { transform: translateY(0); }
  30% { transform: translateY(-4.4px); }
  70% { transform: translateY(4.4px); }
  100% { transform: translateY(0); }
}

/* ===== 3. 普通拆分：上下半页沿切线分离 ===== */
.nav-svg .split-top,
.nav-svg .split-bottom {
  transition: transform 260ms cubic-bezier(0.22, 1, 0.36, 1);
}
.nav-svg .split-cut {
  stroke-dashoffset: 0;
  transition: stroke-dashoffset 380ms cubic-bezier(0.22, 1, 0.36, 1);
}
.nav-svg.icon-pdf_split.is-active .split-top {
  transform: translateY(-0.7px);
}
.nav-svg.icon-pdf_split.is-active .split-bottom {
  transform: translateY(0.7px);
}
.nav-btn:hover .nav-svg.icon-pdf_split .split-top {
  transform: translateY(-1.7px);
}
.nav-btn:hover .nav-svg.icon-pdf_split .split-bottom {
  transform: translateY(1.7px);
}
.nav-btn:hover .nav-svg.icon-pdf_split .split-cut {
  stroke-dashoffset: -4.8;
}

/* ===== 4. 批量重命名：笔尖轻摆 + 文字重写 ===== */
.nav-svg .rename-pen {
  transform-box: fill-box;
  transform-origin: bottom left;
  transition: transform 240ms cubic-bezier(0.22, 1, 0.36, 1);
}
.nav-svg .rename-line {
  stroke-dasharray: 6;
  stroke-dashoffset: 0;
}
.nav-svg.icon-rename.is-active .rename-pen {
  transform: translate(0.5px, -0.5px) rotate(-5deg);
}
.nav-btn:hover .nav-svg.icon-rename .rename-pen {
  animation: navPenWrite 480ms cubic-bezier(0.36, 0, 0.25, 1) 1;
}
.nav-btn:hover .nav-svg.icon-rename .rename-line {
  animation: navLineDraw 420ms ease 1;
}
@keyframes navPenWrite {
  0% { transform: translate(0, 0) rotate(0deg); }
  32% { transform: translate(-1.3px, 1px) rotate(-11deg); }
  68% { transform: translate(0.9px, -0.6px) rotate(5deg); }
  100% { transform: translate(0, 0) rotate(0deg); }
}
@keyframes navLineDraw {
  0% { stroke-dashoffset: 6; }
  100% { stroke-dashoffset: 0; }
}

/* ===== 5. 任务中心：对勾勾勒 + 进度推进 ===== */
.nav-svg .tasks-check {
  stroke-dasharray: 10;
  stroke-dashoffset: 0;
}
.nav-svg .tasks-bar-fill {
  stroke-dasharray: 6;
  stroke-dashoffset: 0;
}
.nav-svg.icon-tasks.is-active .tasks-check {
  animation: navCheckActive 400ms cubic-bezier(0.22, 1, 0.36, 1) 1;
}
.nav-svg.icon-tasks.is-active .tasks-bar-fill {
  animation: navBarActive 460ms cubic-bezier(0.22, 1, 0.36, 1) 1;
}
.nav-btn:hover .nav-svg.icon-tasks .tasks-check {
  animation: navCheckHover 420ms cubic-bezier(0.22, 1, 0.36, 1) 1;
}
.nav-btn:hover .nav-svg.icon-tasks .tasks-bar-fill {
  animation: navBarHover 480ms cubic-bezier(0.22, 1, 0.36, 1) 1;
}
@keyframes navCheckActive {
  0% { stroke-dashoffset: 10; }
  100% { stroke-dashoffset: 0; }
}
@keyframes navCheckHover {
  0% { stroke-dashoffset: 10; }
  100% { stroke-dashoffset: 0; }
}
@keyframes navBarActive {
  0% { stroke-dashoffset: 6; }
  100% { stroke-dashoffset: 0; }
}
@keyframes navBarHover {
  0% { stroke-dashoffset: 6; }
  100% { stroke-dashoffset: 0; }
}

/* ===== 6. 设置：精密齿轮机械转一格 ===== */
.nav-svg .gear-wheel {
  transform-box: fill-box;
  transform-origin: center;
  transition: transform 380ms cubic-bezier(0.34, 1.35, 0.64, 1);
}
.nav-svg.icon-settings.is-active .gear-wheel {
  transform: rotate(22deg);
}
.nav-btn:hover .nav-svg.icon-settings .gear-wheel {
  transform: rotate(67deg);
}

/* ===== 7. 主题图标：太阳旋转 / 弯月摇曳星闪 / 系统明暗翻转 ===== */
.nav-svg .sun-rays,
.nav-svg .sun-core,
.nav-svg .moon-body,
.nav-svg .moon-star,
.nav-svg .monitor-contrast {
  transform-box: fill-box;
  transform-origin: center;
  transition: transform 340ms cubic-bezier(0.22, 1, 0.36, 1), opacity 220ms ease;
}
.nav-btn:hover .nav-svg.icon-sun .sun-rays {
  transform: rotate(45deg) scale(1.07);
}
.nav-btn:hover .nav-svg.icon-sun .sun-core {
  transform: scale(0.92);
}
.nav-btn:hover .nav-svg.icon-moon .moon-body {
  transform: rotate(-14deg);
}
.nav-btn:hover .nav-svg.icon-moon .moon-star {
  animation: navStarTwinkle 520ms ease 1;
}
.nav-btn:hover .nav-svg.icon-monitor .monitor-contrast {
  transform: rotate(180deg);
}
@keyframes navStarTwinkle {
  0% { transform: scale(1); opacity: 1; }
  45% { transform: scale(1.38) rotate(20deg); opacity: 0.55; }
  100% { transform: scale(1); opacity: 1; }
}

/* ===== 8. 侧栏收起/展开箭头 ===== */
.nav-svg .toggle-arrow {
  transform-box: fill-box;
  transform-origin: center;
  transition: transform 220ms cubic-bezier(0.22, 1, 0.36, 1);
}
.nav-svg.icon-sidebar-toggle.is-collapsed .toggle-arrow {
  transform: rotate(180deg);
}
.nav-toggle:hover .nav-svg.icon-sidebar-toggle:not(.is-collapsed) .toggle-arrow {
  transform: translateX(-1.4px);
}
.nav-toggle:hover .nav-svg.icon-sidebar-toggle.is-collapsed .toggle-arrow {
  transform: rotate(180deg) translateX(-1.4px);
}

@media (prefers-reduced-motion: reduce) {
  .nav-svg *,
  .nav-svg {
    animation: none !important;
    transition: none !important;
  }
}
</style>
