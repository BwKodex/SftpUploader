// Secrets: names and state only. A value is typed, sent once and never
// shown or returned; Save and Clear act at once (not part of the batch).
import { useCallback, useEffect, useState } from "react";
import { commands } from "../../ipc/bindings";
import type { SecretView } from "../../ipc/bindings";
import { asAppError } from "../../run/RunContext";
import { Tip } from "../../ui/Tip";

const STATE: Record<SecretView["state"], { text: string; kind: string }> = {
  set: { text: "set", kind: "good" },
  unset: { text: "not set", kind: "warn" },
  unreadable: { text: "unreadable", kind: "bad" },
};

export function SecretsSection({ report }: { report(message: string, error?: boolean): void }) {
  const [secrets, setSecrets] = useState<SecretView[]>([]);
  const [editing, setEditing] = useState<string | null>(null);
  const [value, setValue] = useState("");

  const reload = useCallback(() => {
    commands.listSecrets().then(setSecrets, (e) => report(asAppError(e).message, true));
  }, [report]);
  useEffect(reload, [reload]);

  const act = async (work: () => Promise<unknown>, done: string) => {
    try {
      await work();
      report(done);
    } catch (e) {
      report(asAppError(e).message, true);
    }
    setValue("");
    setEditing(null);
    reload();
  };

  return (
    <section aria-labelledby="secrets-h">
      <h3 id="secrets-h">
        Secrets <span className="badge">values are never shown</span>{" "}
        <Tip text="Stored encrypted for this account on this machine. An environment variable with the same name wins over the stored value." />
      </h3>
      <table aria-label="Secrets">
        <tbody>
          {secrets.map((s) => (
            <tr key={s.name}>
              <td className="mono">{s.name}</td>
              <td>
                <span className={`badge ${STATE[s.state].kind}`}>{STATE[s.state].text}</span>
                {s.viaEnv && <span className="badge info">from the environment</span>}
              </td>
              <td>
                {editing === s.name ? (
                  <span className="row">
                    <input
                      type="password"
                      aria-label={`New value for ${s.name}`}
                      autoComplete="off"
                      autoFocus
                      value={value}
                      onChange={(e) => setValue(e.target.value)}
                    />
                    <button className="primary" disabled={!value} onClick={() => act(() => commands.setSecret(s.name, value), `${s.name} saved.`)}>
                      Save secret
                    </button>
                    <button
                      onClick={() => {
                        setValue("");
                        setEditing(null);
                      }}
                    >
                      Cancel
                    </button>
                  </span>
                ) : (
                  <span className="row">
                    <button aria-label={`Set ${s.name}`} onClick={() => setEditing(s.name)}>
                      Set…
                    </button>
                    {s.state !== "unset" && !s.viaEnv && (
                      <button aria-label={`Clear ${s.name}`} onClick={() => act(() => commands.clearSecret(s.name), `${s.name} cleared.`)}>
                        Clear
                      </button>
                    )}
                  </span>
                )}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </section>
  );
}
