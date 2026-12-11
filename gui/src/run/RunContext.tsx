// The window's Run: starts and cancels Runs over the generated commands,
// wires a fresh RunStore to the two Channels, and on mount re-attaches to
// the backend's active (or last) Run, so a reloaded window carries on.
import { Channel } from "@tauri-apps/api/core";
import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import type { ReactNode } from "react";
import { commands } from "../ipc/bindings";
import type { AppError, ProgressSnapshot, RunEvent, StartRun } from "../ipc/bindings";
import { RunStore } from "./runStore";

export interface RunController {
  /** The current or last Run, null before the first. */
  store: RunStore | null;
  /** True while a Run is going. */
  busy: boolean;
  /** The last command error (start or cancel), for the banner. */
  error: AppError | null;
  clearError(): void;
  start(request: StartRun): Promise<void>;
  /** History's "Retry N failed": a new Run of the files that failed in `runId`. True when it started. */
  retry(runId: string): Promise<boolean>;
  cancel(): Promise<void>;
  /** Answers the Run's host-key question (accepting saves the key). */
  answerHostKey(accept: boolean): Promise<void>;
}

const RunContext = createContext<RunController | null>(null);

function channels(store: RunStore) {
  const events = new Channel<RunEvent>((e) => store.applyEvent(e));
  const progress = new Channel<ProgressSnapshot>((p) => store.applyProgress(p));
  return { events, progress };
}

export function asAppError(e: unknown): AppError {
  if (e && typeof e === "object" && "code" in e && "message" in e) return e as AppError;
  return { code: "io", message: String(e) };
}

export function RunProvider({ children }: { children: ReactNode }) {
  const [store, setStore] = useState<RunStore | null>(null);
  const [error, setError] = useState<AppError | null>(null);
  const storeRef = useRef<RunStore | null>(null);
  storeRef.current = store;

  useEffect(() => {
    let cancelled = false;
    const attached = new RunStore();
    const { events, progress } = channels(attached);
    commands
      .activeRun(events, progress)
      .then((run) => {
        if (cancelled) return;
        if (!run) return;
        attached.runId = run.runId;
        setStore((current) => current ?? attached);
      })
      .catch((e) => !cancelled && setError(asAppError(e)));
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => () => store?.dispose(), [store]);

  const version = useSyncExternalStore(
    store?.subscribe ?? noSubscribe,
    store?.getVersion ?? zero,
  );
  const busy = store !== null && !store.finished;

  const launch = useCallback(
    async (begin: (events: Channel<RunEvent>, progress: Channel<ProgressSnapshot>) => Promise<string>) => {
      setError(null);
      const next = new RunStore();
      const { events, progress } = channels(next);
      try {
        next.runId = await begin(events, progress);
        setStore(next);
        return true;
      } catch (e) {
        next.dispose();
        setError(asAppError(e));
        return false;
      }
    },
    [],
  );

  const start = useCallback(
    async (request: StartRun) => {
      await launch((events, progress) => commands.startRun(request, events, progress));
    },
    [launch],
  );

  const retry = useCallback(
    (runId: string) => launch((events, progress) => commands.retryFailed(runId, events, progress)),
    [launch],
  );

  const answerHostKey = useCallback(async (accept: boolean) => {
    const runId = storeRef.current?.runId;
    if (!runId) return;
    try {
      await commands.confirmHostKey(runId, accept);
    } catch (e) {
      setError(asAppError(e));
    }
  }, []);

  const cancel = useCallback(async () => {
    const runId = storeRef.current?.runId;
    if (!runId) return;
    try {
      await commands.cancelRun(runId);
    } catch (e) {
      setError(asAppError(e));
    }
  }, []);

  const value = useMemo<RunController>(
    () => ({ store, busy, error, clearError: () => setError(null), start, retry, cancel, answerHostKey }),
    // `version` re-creates the value so consumers re-render on Run changes.
    [store, busy, error, start, retry, cancel, answerHostKey, version],
  );
  return <RunContext.Provider value={value}>{children}</RunContext.Provider>;
}

const noSubscribe = () => () => {};
const zero = () => 0;

export function useRun(): RunController {
  const run = useContext(RunContext);
  if (!run) throw new Error("useRun outside RunProvider");
  return run;
}
