import { computed, ref } from "vue";

export type ThemeMode = "system" | "light" | "dark";
export const THEME_STORAGE_KEY = "file-toolbox.ui.theme";

const themeMode = ref<ThemeMode>(readStoredTheme());
const systemDark = ref<boolean>(readSystemDark());

function getStorage(): Storage | null {
  try {
    if (typeof window !== "undefined" && window.localStorage && typeof window.localStorage.getItem === "function") {
      return window.localStorage;
    }
  } catch {
    // Fall through to global localStorage check.
  }
  try {
    if (typeof localStorage !== "undefined" && localStorage && typeof localStorage.getItem === "function") {
      return localStorage;
    }
  } catch {
    // Ignore storage errors in restricted environments.
  }
  return null;
}

function readStoredTheme(): ThemeMode {
  try {
    const storage = getStorage();
    if (!storage) return "system";
    const raw = storage.getItem(THEME_STORAGE_KEY);
    if (raw === "light" || raw === "dark" || raw === "system") return raw;
  } catch {
    // Ignore storage errors in restricted environments.
  }
  return "system";
}

function readSystemDark(): boolean {
  try {
    if (typeof window !== "undefined" && typeof window.matchMedia === "function") {
      return window.matchMedia("(prefers-color-scheme: dark)").matches;
    }
  } catch {
    // Ignore matchMedia errors in SSR/headless fixtures.
  }
  return false;
}

const resolvedTheme = computed<"light" | "dark">(() =>
  themeMode.value === "system" ? (systemDark.value ? "dark" : "light") : themeMode.value,
);

const themeLabel = computed(() => {
  if (themeMode.value === "light") return "浅色";
  if (themeMode.value === "dark") return "深色";
  return "自动";
});

function syncNativeWindowTheme() {
  try {
    if (typeof window !== "undefined") {
      void window.desktopAPI?.setWindowTheme?.(themeMode.value)?.catch(() => {});
    }
  } catch {
    // Ignore when native desktop bridge is unavailable.
  }
}

function applyThemeToDocument() {
  try {
    if (typeof document !== "undefined" && document.documentElement) {
      const resolved = resolvedTheme.value;
      if (resolved === "dark") {
        document.documentElement.setAttribute("data-theme", "dark");
      } else {
        document.documentElement.removeAttribute("data-theme");
      }
      if (document.documentElement.style) {
        document.documentElement.style.colorScheme = resolved;
      }
    }
  } catch {
    // Ignore DOM access issues in minimal test environments.
  }
  syncNativeWindowTheme();
}

let mediaCleanup: (() => void) | null = null;

function ensureSystemListener() {
  if (mediaCleanup) return;
  try {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") return;
    const query = window.matchMedia("(prefers-color-scheme: dark)");
    systemDark.value = query.matches;
    const onChange = (event: MediaQueryListEvent) => {
      systemDark.value = event.matches;
      applyThemeToDocument();
    };
    if (typeof query.addEventListener === "function") {
      query.addEventListener("change", onChange);
      mediaCleanup = () => query.removeEventListener("change", onChange);
    } else if (typeof query.addListener === "function") {
      query.addListener(onChange);
      mediaCleanup = () => query.removeListener(onChange);
    }
  } catch {
    // Ignore in environments without matchMedia listener support.
  }
}

export function disposeThemeListener() {
  mediaCleanup?.();
  mediaCleanup = null;
}

export function setTheme(mode: ThemeMode) {
  themeMode.value = mode;
  try {
    getStorage()?.setItem(THEME_STORAGE_KEY, mode);
  } catch {
    // Ignore storage quota/permission errors.
  }
  applyThemeToDocument();
}

export function cycleTheme() {
  const order: ThemeMode[] = ["system", "light", "dark"];
  const next = order[(order.indexOf(themeMode.value) + 1) % order.length];
  setTheme(next);
}

export function initTheme() {
  themeMode.value = readStoredTheme();
  ensureSystemListener();
  applyThemeToDocument();
}

export function useTheme() {
  ensureSystemListener();
  applyThemeToDocument();
  return {
    themeMode,
    resolvedTheme,
    themeLabel,
    setTheme,
    cycleTheme,
  };
}
