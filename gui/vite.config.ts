import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";

// `--mode mock` builds the app over the in-memory mock backend
// (src/ipc/mock/) so it runs in a plain browser: `npm run dev:mock` for a
// look without Tauri, and the Playwright tests (e2e/).
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  // `..` so the app can use the icon in assets/icon at the repository root.
  server: { port: 5173, strictPort: true, fs: { allow: [".."] } },
  build: { target: "es2022" },
  test: {
    environment: "jsdom",
    globals: true,
    setupFiles: ["src/test/setup.ts"],
    include: ["src/**/*.test.{ts,tsx}"],
  },
});
