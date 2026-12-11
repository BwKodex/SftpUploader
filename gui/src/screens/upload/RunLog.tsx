// The Run's log pane: one line per coarse event, newest at the bottom.
import { useEffect, useRef } from "react";
import { useRun } from "../../run/RunContext";

export function RunLog() {
  const { store } = useRun();
  const ref = useRef<HTMLPreElement>(null);
  const lines = store?.log ?? [];
  const count = lines.length;
  useEffect(() => {
    const el = ref.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [count]);
  return (
    <pre ref={ref} role="log" aria-label="Run log" className="log">
      {count ? lines.join("\n") : "No Run yet."}
    </pre>
  );
}
