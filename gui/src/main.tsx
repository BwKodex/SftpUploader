import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./app/App";
import "./styles.css";

async function boot() {
  // `--mode mock`: no Tauri, an in-memory backend with a scripted Run.
  if (import.meta.env.MODE === "mock") {
    const { installMockBackend } = await import("./ipc/mock/backend");
    const tickMs = Number(new URLSearchParams(location.search).get("tick") ?? 400);
    const backend = installMockBackend({ scripted: { tickMs, failing: ["b/003.dat"] } });
    (window as unknown as { __mockBackend: unknown }).__mockBackend = backend;
  }
  createRoot(document.getElementById("root")!).render(
    <StrictMode>
      <App />
    </StrictMode>,
  );
}

void boot();
