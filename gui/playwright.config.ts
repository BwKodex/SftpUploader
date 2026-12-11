import { defineConfig, devices } from "@playwright/test";

// Browser tests of key flows over the mock backend (`vite --mode mock`).
// There is no Tauri WebDriver on macOS, so the real app is only covered by
// the launch smoke test (src-tauri, `--smoke-test`).
export default defineConfig({
  testDir: "e2e",
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  retries: process.env.CI ? 1 : 0,
  reporter: process.env.CI ? "github" : "list",
  use: { baseURL: "http://localhost:5174", trace: "retain-on-failure" },
  projects: [{ name: "chromium", use: { ...devices["Desktop Chrome"] } }],
  webServer: {
    command: "npx vite --mode mock --port 5174 --strictPort",
    url: "http://localhost:5174",
    reuseExistingServer: !process.env.CI,
  },
});
