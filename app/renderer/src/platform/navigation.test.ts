import { describe, expect, it } from "vitest";
import { panelInfo, panelOrder } from "./navigation";

describe("desktop navigation", () => {
  it("gives each panel one position and advertises file drop only on tools", () => {
    expect(panelOrder).toEqual(["pdf_workbench", "scan_split", "pdf_split", "rename", "tasks", "about"]);
    for (const key of panelOrder) {
      expect(panelInfo(key).key).toBe(key);
      expect(panelInfo(key).acceptsFiles).toBe(key !== "tasks" && key !== "about");
    }
  });
  it("opens the workbench when a saved panel is absent or obsolete", () => {
    for (const key of [null, "unknown", "toString", "__proto__"]) {
      expect(panelInfo(key).key).toBe("pdf_workbench");
    }
  });
});
