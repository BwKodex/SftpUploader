// PROTOTYPE: three structurally different app shells, switch with ?variant=A|B|C or the bottom bar / ← →.
import { useEffect, useState } from "react";
import { ThemeToggle } from "./panels";
import { useStore } from "./mock";
import { VariantA } from "./VariantA";
import { VariantB } from "./VariantB";
import { VariantC } from "./VariantC";

const VARIANTS = [["A", "Sidebar app", VariantA], ["B", "Tabs + run strip", VariantB], ["C", "Run console + drawers", VariantC]] as const;
const read = () => new URLSearchParams(location.search).get("variant") ?? "A";

export function App() {
  const [v, setV] = useState(read());
  const theme = useStore((s) => s.theme); useEffect(() => { document.documentElement.dataset.theme = theme; }, [theme]);
  const go = (d: number) => { const i = VARIANTS.findIndex(([k]) => k === v); const n = VARIANTS[(i + d + VARIANTS.length) % VARIANTS.length][0];
    const u = new URL(location.href); u.searchParams.set("variant", n); history.replaceState(null, "", u); setV(n); };
  useEffect(() => { const h = (e: KeyboardEvent) => { if ((e.target as HTMLElement).closest("input,textarea")) return; if (e.key === "ArrowLeft") go(-1); if (e.key === "ArrowRight") go(1); };
    window.addEventListener("keydown", h); return () => window.removeEventListener("keydown", h); });
  const cur = VARIANTS.find(([k]) => k === v) ?? VARIANTS[0]; const Cur = cur[2];
  return (<><Cur />
    <div className="switcher"><button onClick={() => go(-1)}>←</button><span>{cur[0]} ({cur[1]})</span><button onClick={() => go(1)}>→</button><ThemeToggle /></div></>);
}
