// The host-key prompt: a modal over every screen while the window's Run
// waits on a server whose host key is not pinned. Trusting saves the key
// (later Runs do not ask); rejecting ends the Run with exit code 3.
import { useEffect, useRef, useState } from "react";
import { useRun } from "../run/RunContext";

export function HostKeyModal() {
  const run = useRun();
  const ask = run.store?.hostKey ?? null;
  const [answering, setAnswering] = useState(false);
  const trustRef = useRef<HTMLButtonElement>(null);
  const fingerprint = ask?.sha256 ?? null;

  useEffect(() => {
    setAnswering(false);
    if (fingerprint) trustRef.current?.focus();
  }, [fingerprint]);

  if (!ask) return null;
  const answer = async (accept: boolean) => {
    setAnswering(true);
    await run.answerHostKey(accept);
  };
  return (
    <div className="modalbg">
      <div className="modal card" role="dialog" aria-modal="true" aria-labelledby="hostkey-title" aria-describedby="hostkey-text">
        <h2 id="hostkey-title">Unknown host key</h2>
        <p id="hostkey-text">
          This is the first connection to{" "}
          <b>
            {ask.host}:{ask.port}
          </b>
          . No host key is pinned for it. Compare the fingerprint with the one the server administrator gives you before
          trusting it; a different key later is refused.
        </p>
        <div className="mono fingerprint">{ask.sha256}</div>
        <div className="mono fingerprint muted">{ask.md5}</div>
        <p className="muted small">Trusting saves the SHA-256 fingerprint as your sftp.host_key_fingerprint. Rejecting stops the Run (exit 3).</p>
        <div className="row">
          <button ref={trustRef} className="primary" disabled={answering} onClick={() => answer(true)}>
            Trust and continue
          </button>
          <button disabled={answering} onClick={() => answer(false)}>
            Reject
          </button>
        </div>
      </div>
    </div>
  );
}
