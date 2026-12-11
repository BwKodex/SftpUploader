// The theme: dark by default, light as the option, saved as `ui.theme`.
// "system" follows the OS setting.
import { useCallback, useEffect, useState } from "react";
import { commands } from "../ipc/bindings";
import type { Theme } from "../ipc/bindings";

type Applied = "dark" | "light";

function resolve(theme: Theme): Applied {
  if (theme === "system") {
    return window.matchMedia("(prefers-color-scheme: light)").matches ? "light" : "dark";
  }
  return theme;
}

export function useTheme(saved: Theme | null) {
  const [theme, setTheme] = useState<Theme>(saved ?? "dark");
  useEffect(() => {
    if (saved) setTheme(saved);
  }, [saved]);
  const applied = resolve(theme);
  useEffect(() => {
    document.documentElement.dataset.theme = applied;
  }, [applied]);

  const toggle = useCallback(() => {
    const next: Theme = applied === "dark" ? "light" : "dark";
    setTheme(next);
    // The theme applies at once; a failed save only loses the persistence.
    commands.setTheme(next).catch(() => {});
  }, [applied]);

  return { applied, toggle };
}
