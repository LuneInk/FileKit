import { beforeEach, describe, expect, it } from "vitest";
import { THEME_STORAGE_KEY, cycleTheme, initTheme, setTheme, useTheme } from "./useTheme";

function createMemoryStorage(): Storage {
  const store = new Map<string, string>();
  return {
    get length() {
      return store.size;
    },
    clear() {
      store.clear();
    },
    getItem(key: string) {
      return store.has(key) ? store.get(key)! : null;
    },
    key(index: number) {
      return Array.from(store.keys())[index] ?? null;
    },
    removeItem(key: string) {
      store.delete(key);
    },
    setItem(key: string, value: string) {
      store.set(key, String(value));
    },
  };
}

describe("useTheme", () => {
  let memoryStorage: Storage;

  beforeEach(() => {
    memoryStorage = createMemoryStorage();
    Object.defineProperty(window, "localStorage", {
      value: memoryStorage,
      configurable: true,
      writable: true,
    });
    document.documentElement.removeAttribute("data-theme");
    document.documentElement.style.colorScheme = "";
    setTheme("system");
  });

  it("persists light/dark/system choices and updates data-theme attribute", () => {
    const { themeMode, resolvedTheme, themeLabel } = useTheme();
    setTheme("dark");
    expect(themeMode.value).toBe("dark");
    expect(resolvedTheme.value).toBe("dark");
    expect(themeLabel.value).toBe("深色");
    expect(memoryStorage.getItem(THEME_STORAGE_KEY)).toBe("dark");
    expect(document.documentElement.getAttribute("data-theme")).toBe("dark");

    setTheme("light");
    expect(resolvedTheme.value).toBe("light");
    expect(themeLabel.value).toBe("浅色");
    expect(memoryStorage.getItem(THEME_STORAGE_KEY)).toBe("light");
    expect(document.documentElement.getAttribute("data-theme")).toBeNull();
  });

  it("cycles through system -> light -> dark -> system", () => {
    const { themeMode } = useTheme();
    expect(themeMode.value).toBe("system");
    cycleTheme();
    expect(themeMode.value).toBe("light");
    cycleTheme();
    expect(themeMode.value).toBe("dark");
    cycleTheme();
    expect(themeMode.value).toBe("system");
  });

  it("restores stored preference on initTheme and syncs native window theme", () => {
    const synced: string[] = [];
    (window as unknown as { desktopAPI?: { setWindowTheme?: (mode: string) => Promise<void> } }).desktopAPI = {
      setWindowTheme: async (mode) => {
        synced.push(mode);
      },
    };
    memoryStorage.setItem(THEME_STORAGE_KEY, "dark");
    initTheme();
    expect(document.documentElement.getAttribute("data-theme")).toBe("dark");
    setTheme("light");
    expect(synced).toEqual(["dark", "light"]);
    delete (window as unknown as { desktopAPI?: unknown }).desktopAPI;
  });
});
