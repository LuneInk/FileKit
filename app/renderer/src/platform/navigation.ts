import type { NavIconName } from "../components/common/NavIcon.vue";

type Item = { key: string; label: string; icon: NavIconName; acceptsFiles: boolean };

export const topItems = [
  { key: "pdf_workbench", label: "PDF 工作台", icon: "workbench", acceptsFiles: true },
  { key: "scan_split", label: "扫描拆分", icon: "scan_split", acceptsFiles: true },
  { key: "pdf_split", label: "普通拆分", icon: "pdf_split", acceptsFiles: true },
  { key: "rename", label: "重命名", icon: "rename", acceptsFiles: true },
  { key: "tasks", label: "任务中心", icon: "tasks", acceptsFiles: false },
] as const satisfies readonly Item[];

export const bottomItems = [
  { key: "about", label: "设置", icon: "settings", acceptsFiles: false },
] as const satisfies readonly Item[];

const items = [...topItems, ...bottomItems];
export type PanelKey = (typeof items)[number]["key"];
export const panelOrder = items.map(item => item.key);

export function panelInfo(key: string | null) {
  return items.find(item => item.key === key) ?? topItems[0];
}
