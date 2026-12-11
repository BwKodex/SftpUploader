// The app shell: sidebar navigation, theme, and the window's Run.
import { useEffect, useState } from "react";
// The application icon (assets/icon, from the design branch).
import iconUrl from "../../../assets/icon/sftpuploader.svg";
import { commands } from "../ipc/bindings";
import type { AppInfo } from "../ipc/bindings";
import { RunProvider, useRun } from "../run/RunContext";
import { HostKeyModal } from "./HostKeyModal";
import { InternalErrorDialog } from "./InternalErrorDialog";
import { SCREENS } from "./screens";
import type { ScreenId } from "./screens";
import { useTheme } from "./theme";

export function App() {
  return (
    <RunProvider>
      <Shell />
    </RunProvider>
  );
}

function Shell() {
  const [page, setPage] = useState<ScreenId>("upload");
  const [info, setInfo] = useState<AppInfo | null>(null);
  const theme = useTheme(info?.theme ?? null);
  const run = useRun();

  useEffect(() => {
    commands.appInfo().then(setInfo, () => {});
    // Ends the launch smoke test; harmless otherwise.
    commands.appReady().catch(() => {});
  }, []);

  const current = SCREENS.find((s) => s.id === page) ?? SCREENS[0];
  const Screen = current.component;
  const kex = run.store?.kex;
  return (
    <div className="shell">
      <nav aria-label="Screens">
        <div className="brand">
          <img src={iconUrl} alt="" width={28} height={28} />
          <span>SftpUploader</span>
        </div>
        {SCREENS.map((s) => (
          <button
            key={s.id}
            className="navlink"
            aria-current={s.id === page ? "page" : undefined}
            onClick={() => setPage(s.id)}
          >
            {s.label}
            {s.id === "upload" && run.busy && <span className="dot" aria-label="Run in progress" />}
          </button>
        ))}
        <div className="grow" />
        {kex && (
          <div className="muted small" title={kex.algorithm}>
            {kex.postQuantum ? "Post-quantum key exchange" : "Classical key exchange"}
          </div>
        )}
        <button className="themebtn" onClick={theme.toggle}>
          {theme.applied === "dark" ? "Light theme" : "Dark theme"}
        </button>
        <div className="muted small">{info ? `Version ${info.version}` : ""}</div>
      </nav>
      <main>
        <Screen navigate={setPage} />
      </main>
      <HostKeyModal />
      <InternalErrorDialog />
    </div>
  );
}
