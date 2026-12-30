import { createApp } from "vue";
import App from "./App.vue";
import "./styles.css";
import { installDesktopBridge } from "./platform/tauri-bridge";
import { initTheme } from "./composables/useTheme";

async function bootstrap(): Promise<void> {
  initTheme();
  try {
    await installDesktopBridge();
    initTheme();
  } catch (error) {
    console.error("Failed to install desktop bridge", error);
  }
  createApp(App).mount("#app");
}

void bootstrap();
