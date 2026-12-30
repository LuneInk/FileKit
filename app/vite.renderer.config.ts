import { defineConfig } from "vite";
import vue from "@vitejs/plugin-vue";
import { resolve } from "path";
import tauri from "./src-tauri/tauri.conf.json" with { type: "json" };

export default defineConfig(({ command }) => ({
  plugins: [
    vue(),
    {
      name: "file-toolbox-tauri-csp",
      transformIndexHtml(html: string) {
        // Keep a single WebView2 policy across dev, release, and test builds.
        const policy = tauri.app.security.csp;
        const csp = command === "serve"
          ? policy.replace("connect-src ", "connect-src 'self' ws://localhost:5173 ws://127.0.0.1:5173 ")
          : policy;
        const tag = /(<meta\s+http-equiv="Content-Security-Policy"\s+content=")[^"]*(")/i;
        if (!tag.test(html)) throw new Error("Missing renderer CSP");
        return html.replace(tag, (_, prefix, end) => prefix + csp + end);
      },
    },
  ],
  root: resolve(import.meta.dirname, "renderer"),
  base: "./",
  build: {
    outDir: resolve(import.meta.dirname, "dist/renderer"),
    emptyOutDir: true,
  },
  resolve: {
    alias: {
      "@": resolve(import.meta.dirname, "renderer/src"),
    },
  },
  server: {
    port: 5173,
    strictPort: true,
  },
}));
