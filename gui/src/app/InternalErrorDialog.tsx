// The internal-error dialog: the backend hit a bug (a panic, logged with a
// masked backtrace) and says so with the `internal-error` event. The user
// can export diagnostics to report it.
import { listen } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";
import type { InternalError } from "../ipc/bindings";
import { DiagnosticsDialog } from "../screens/settings/DiagnosticsDialog";

export const INTERNAL_ERROR_EVENT = "internal-error";

export function InternalErrorDialog() {
  const [error, setError] = useState<InternalError | null>(null);
  const [exporting, setExporting] = useState(false);

  useEffect(() => {
    let unlisten: (() => void) | null = null;
    let gone = false;
    listen<InternalError>(INTERNAL_ERROR_EVENT, (e) => setError(e.payload)).then(
      (stop) => (gone ? stop() : (unlisten = stop)),
      () => {},
    );
    return () => {
      gone = true;
      unlisten?.();
    };
  }, []);

  if (!error) return null;
  if (exporting) {
    return (
      <DiagnosticsDialog
        intro="The bundle includes the masked log lines of the error."
        onClose={() => {
          setExporting(false);
          setError(null);
        }}
      />
    );
  }
  return (
    <div className="modalbg">
      <div className="modal card" role="alertdialog" aria-modal="true" aria-labelledby="ie-title" aria-describedby="ie-text">
        <h2 id="ie-title">Internal error</h2>
        <p id="ie-text">
          SftpUploader hit an internal error and logged the details. The action that failed did not finish; you can keep working, or
          restart the app if something looks wrong.
        </p>
        <div className="mono fingerprint">{error.message}</div>
        <p className="muted small">To report it, export diagnostics: a masked bundle with the error's log lines, which you check before saving.</p>
        <div className="row">
          <button className="primary" onClick={() => setExporting(true)}>
            Export diagnostics…
          </button>
          <button onClick={() => setError(null)}>Close</button>
        </div>
      </div>
    </div>
  );
}
