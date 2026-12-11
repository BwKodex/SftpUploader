// Export diagnostics: collects the masked Diagnostics Bundle, shows what it
// includes (and what was left out, and why) before anything is saved, then
// saves exactly that bundle to a file the user picks. Nothing is sent.
import { save } from "@tauri-apps/plugin-dialog";
import { useEffect, useState } from "react";
import { commands } from "../../ipc/bindings";
import type { AppError, DiagnosticsPreview } from "../../ipc/bindings";
import { asAppError } from "../../run/RunContext";

export function DiagnosticsDialog({ onClose, intro }: { onClose(): void; intro?: string }) {
  const [preview, setPreview] = useState<DiagnosticsPreview | null>(null);
  const [error, setError] = useState<AppError | null>(null);
  const [saved, setSaved] = useState<string | null>(null);

  useEffect(() => {
    commands.diagnosticsPreview().then(setPreview, (e) => setError(asAppError(e)));
  }, []);

  const saveBundle = async () => {
    const path = await save({ defaultPath: "sftpuploader-diagnostics.json", filters: [{ name: "Diagnostics Bundle", extensions: ["json"] }] });
    if (!path) return;
    try {
      await commands.exportDiagnostics(path);
      setSaved(path);
    } catch (e) {
      setError(asAppError(e));
    }
  };

  return (
    <div className="modalbg">
      <div className="modal card wide" role="dialog" aria-modal="true" aria-labelledby="diag-title">
        <h2 id="diag-title">Export diagnostics</h2>
        {intro && <p>{intro}</p>}
        <p className="muted small">
          A masked bundle you can share: no file lists, Manifests, Reports or Secrets; host names, users and paths are replaced by
          tokens. Check what it includes before saving. Nothing is sent anywhere.
        </p>
        {error && <div className="alert" role="alert">{error.message}</div>}
        {!preview && !error && <p className="muted">Collecting…</p>}
        {preview && (
          <>
            <h3>Included</h3>
            <ul className="parts" aria-label="Included parts">
              {preview.parts.map((p) => (
                <li key={p.id}>
                  <details>
                    <summary>{p.title}</summary>
                    <pre className="log small">{p.content}</pre>
                  </details>
                </li>
              ))}
            </ul>
            {preview.omitted.length > 0 && (
              <>
                <h3>Left out</h3>
                <ul aria-label="Left-out parts">
                  {preview.omitted.map((o) => (
                    <li key={o.id}>
                      {o.title}: <span className="muted">{o.reason}</span>
                    </li>
                  ))}
                </ul>
              </>
            )}
          </>
        )}
        {saved && (
          <div className="card result good" role="status">
            Saved to <span className="mono">{saved}</span>.
          </div>
        )}
        <div className="row">
          <button className="primary" disabled={!preview || !!saved} onClick={saveBundle}>
            Save bundle…
          </button>
          <button onClick={onClose}>{saved ? "Close" : "Cancel"}</button>
        </div>
      </div>
    </div>
  );
}
