import { act, render, screen, waitFor, within } from "@testing-library/react";
import { App } from "./App";
import { renderApp } from "../test/render";
import * as fixtures from "../ipc/mock/fixtures";

describe("the shell", () => {
  it("has a sidebar with the five screens and opens on Upload", async () => {
    await renderApp();

    const nav = screen.getByRole("navigation");
    const links = within(nav).getAllByRole("button").map((b) => b.textContent);
    expect(links).toEqual(expect.arrayContaining(["Upload", "History", "Restore", "Settings", "Help"]));
    expect(within(nav).getByRole("button", { name: "Upload" })).toHaveAttribute("aria-current", "page");
  });

  it("switches screens from the sidebar", async () => {
    const { user } = await renderApp();

    await user.click(screen.getByRole("button", { name: "History" }));

    expect(screen.getByRole("heading", { name: "History" })).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "Upload" })).not.toBeInTheDocument();
  });

  it("uses the dark theme by default and saves the light option", async () => {
    const { backend, user } = await renderApp();
    expect(document.documentElement.dataset.theme).toBe("dark");

    await user.click(screen.getByRole("button", { name: /light theme/i }));

    expect(document.documentElement.dataset.theme).toBe("light");
    expect(backend.callsOf("set_theme").map((c) => c.args.theme)).toEqual(["light"]);
  });

  it("starts in the saved light theme", async () => {
    await renderApp({ info: { ...fixtures.appInfo, theme: "light" } });

    await waitFor(() => expect(document.documentElement.dataset.theme).toBe("light"));
  });

  it("shows the version and tells the backend it is ready", async () => {
    const { backend } = await renderApp();

    expect(await screen.findByText(/2026\.12\.0/)).toBeInTheDocument();
    await waitFor(() => expect(backend.callsOf("app_ready")).toHaveLength(1));
  });

  it("re-attaches to the active Run after a window reload", async () => {
    const { backend, user, unmount } = await renderApp();
    await user.click(screen.getByRole("button", { name: /upload now/i }));
    await waitFor(() => expect(backend.run).not.toBeNull());
    act(() => {
      backend.emit({ kind: "phase", source: "scanner-a", phase: "uploading" });
      backend.outcome("scanner-a", "a/001.tif", "succeeded", { bytesSent: 10 });
      backend.progress({ phase: "uploading", source: "scanner-a", filesDone: 1, filesTotal: 4, bytesAcked: 10, bytesTotal: 40 });
    });

    unmount();
    render(<App />);

    expect(await screen.findByText("1 / 4 files")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /cancel/i })).toBeInTheDocument();
    // Events after the reload still arrive.
    act(() => backend.finish({ totals: { succeeded: 4 } }));
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent(/everything delivered/i));
    expect(backend.callsOf("active_run")).toHaveLength(2);
  });
});
