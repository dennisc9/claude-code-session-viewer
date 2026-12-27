/// <reference types="vitest/config" />
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// @ts-expect-error process is a nodejs global
const host = process.env.TAURI_DEV_HOST;

// https://vite.dev/config/
export default defineConfig(async () => ({
  plugins: [react()],

  // Vitest config: jsdom DOM, global describe/it/expect, jest-dom matchers.
  test: {
    environment: "jsdom",
    globals: true,
    // Refuses to run in the real home folder. Only Vitest loads it, not `tauri dev` or a build.
    globalSetup: ["./scripts/home-guard.js"],
    setupFiles: ["./src/test/setup.ts"],
    css: false,
    // Node 25+ has its own localStorage global, which hides jsdom's in tests.
    execArgv: ["--no-experimental-webstorage"],
  },

  // Vite options tailored for Tauri development and only applied in `tauri dev` or `tauri build`
  //
  // 1. prevent Vite from obscuring rust errors
  clearScreen: false,
  // 2. tauri expects a fixed port, fail if that port is not available
  server: {
    port: 1420,
    strictPort: true,
    host: host || false,
    hmr: host
      ? {
          protocol: "ws",
          host,
          port: 1421,
        }
      : undefined,
    watch: {
      // 3. tell Vite to ignore watching `src-tauri`
      ignored: ["**/src-tauri/**"],
    },
  },
}));
