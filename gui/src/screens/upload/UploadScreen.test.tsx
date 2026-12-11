import { act, screen, waitFor, within } from "@testing-library/react";
import { renderApp } from "../../test/render";
import * as fixtures from "../../ipc/mock/fixtures";

const sourcesCard = () => screen.getByRole("group", { name: "Sources" });
const fileTable = () => screen.getByRole("table", { name: "Files" });

async function startUpload() {
  const app = await renderApp();
  await app.user.click(screen.getByRole("button", { name: /upload now/i }));
  await waitFor(() => expect(app.backend.run).not.toBeNull());
  return app;
}

describe("Source checkboxes", () => {
  it("lists every Source with the enabled ones checked", async () => {
    await renderApp();

    const card = sourcesCard();
    expect(within(card).getByRole("checkbox", { name: "scanner-a" })).toBeChecked();
    expect(within(card).getByRole("checkbox", { name: "scanner-b" })).toBeChecked();
    expect(within(card).getByRole("checkbox", { name: "exports" })).not.toBeChecked();
  });

  it("runs only the checked Sources", async () => {
    const { backend, user } = await renderApp();

    await user.click(within(sourcesCard()).getByRole("checkbox", { name: "scanner-a" }));
    await user.click(screen.getByRole("button", { name: /upload now/i }));

    const [call] = backend.callsOf("start_run");
    expect(call.args.request).toEqual({ mode: "upload", sources: ["scanner-b"] });
  });

  it("applies the selection to a Dry Run too", async () => {
    const { backend, user } = await renderApp();

    await user.click(within(sourcesCard()).getByRole("checkbox", { name: "exports" }));
    await user.click(screen.getByRole("button", { name: /dry run/i }));

    const [call] = backend.callsOf("start_run");
    expect(call.args.request).toEqual({ mode: "dryRun", sources: ["scanner-a", "scanner-b", "exports"] });
  });

  it("cannot start a Run with no Source checked", async () => {
    const { user } = await renderApp();

    await user.click(within(sourcesCard()).getByRole("button", { name: "none" }));

    expect(screen.getByRole("button", { name: /upload now/i })).toBeDisabled();
    expect(screen.getByRole("button", { name: /dry run/i })).toBeDisabled();
  });

  it("shows each Source's rules read-only", async () => {
    const { user } = await renderApp();

    await user.click(within(sourcesCard()).getByRole("button", { name: "rules of scanner-a" }));

    const rules = screen.getByRole("list", { name: "Rules of scanner-a" });
    expect(within(rules).getByText("\\.xml$")).toBeInTheDocument();
    expect(within(rules).getByText(/images/)).toBeInTheDocument();
    expect(within(rules).queryByRole("textbox")).not.toBeInTheDocument();
  });
});

describe("a Run", () => {
  it("shows the uploading-now card from the progress channel", async () => {
    const { backend } = await startUpload();

    act(() =>
      backend.progress({
        phase: "uploading",
        source: "scanner-a",
        filesDone: 3,
        filesTotal: 10,
        bytesAcked: 30 * fixtures.MiB,
        bytesTotal: 100 * fixtures.MiB,
        active: [{ source: "scanner-a", path: "g1/img_0004.tif", bytesAcked: 2 * fixtures.MiB, bytesTotal: 8 * fixtures.MiB, speed: 4 * fixtures.MiB }],
        totalSpeed: 5 * fixtures.MiB,
      }),
    );

    const card = await screen.findByRole("region", { name: "Uploading now" });
    expect(within(card).getByText("3 / 10 files")).toBeInTheDocument();
    expect(within(card).getByText("30.0 MiB / 100.0 MiB")).toBeInTheDocument();
    expect(within(card).getByText("5.0 MiB/s")).toBeInTheDocument();
    expect(within(card).getByText("g1/img_0004.tif")).toBeInTheDocument();
    expect(within(card).getByText(/ETA 14s/)).toBeInTheDocument();
  });

  it("lists files per Source in an expandable table with a failed-only filter", async () => {
    const { backend, user } = await startUpload();
    act(() => {
      backend.emit({ kind: "scanned", source: "scanner-a", files: 3, bytes: 30 });
      backend.outcome("scanner-a", "g1/a.tif", "succeeded");
      backend.outcome("scanner-a", "g1/b.tif", "failed", { reason: "permission denied" });
      backend.outcome("scanner-b", "c.dat", "uploading");
    });

    const table = await waitFor(fileTable);
    const groupA = await within(table).findByRole("button", { name: /scanner-a/ });
    expect(groupA).toHaveAttribute("aria-expanded", "false");
    expect(within(table).queryByText("g1/a.tif")).not.toBeInTheDocument();
    expect(within(table).getByText("1 failed")).toBeInTheDocument();

    await user.click(groupA);
    expect(within(table).getByText("g1/a.tif")).toBeInTheDocument();
    expect(within(table).getByText("permission denied")).toBeInTheDocument();

    await user.click(screen.getByRole("checkbox", { name: "Failed only" }));
    expect(within(table).queryByText("g1/a.tif")).not.toBeInTheDocument();
    expect(within(table).getByText("g1/b.tif")).toBeInTheDocument();
  });

  it("expands and collapses every Source at once", async () => {
    const { backend, user } = await startUpload();
    act(() => {
      backend.outcome("scanner-a", "a.dat", "succeeded");
      backend.outcome("scanner-b", "b.dat", "succeeded");
    });
    const table = await waitFor(fileTable);
    await within(table).findByText(/scanner-b/);

    await user.click(screen.getByRole("button", { name: "Expand all" }));
    expect(within(table).getByText("a.dat")).toBeInTheDocument();
    expect(within(table).getByText("b.dat")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Collapse all" }));
    expect(within(table).queryByText("a.dat")).not.toBeInTheDocument();
  });

  it("marks Archives in the table with their member count", async () => {
    const { backend, user } = await startUpload();
    act(() => {
      backend.emit({ kind: "archiveBuilt", source: "scanner-a", path: "g1.zip", members: 42, bytes: 1000 });
      backend.outcome("scanner-a", "g1.zip", "uploading");
    });
    const table = await waitFor(fileTable);
    await user.click(await within(table).findByRole("button", { name: /scanner-a/ }));

    expect(within(table).getByText("Archive, 42 files")).toBeInTheDocument();
  });

  it("cancels and shows how the Run ended, with the log", async () => {
    const { backend, user } = await startUpload();
    act(() => backend.emit({ kind: "warning", source: "scanner-a", message: "slow disk" }));

    await user.click(await screen.findByRole("button", { name: /cancel/i }));

    expect(backend.callsOf("cancel_run").map((c) => c.args.runId)).toEqual([backend.runId]);
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent(/cancelled/i));
    const log = screen.getByRole("log");
    expect(log).toHaveTextContent("scanner-a: warning: slow disk");
    expect(screen.getByRole("button", { name: /upload now/i })).toBeEnabled();
  });

  it("reports a Run that could not start", async () => {
    const backend = new (await import("../../ipc/mock/backend")).MockBackend();
    backend.startError = { code: "lockHeld", message: "another Run holds the run lock (pid 42)" };
    const { user } = await renderApp(backend);

    await user.click(screen.getByRole("button", { name: /upload now/i }));

    expect(await screen.findByRole("alert")).toHaveTextContent("another Run holds the run lock (pid 42)");
  });
});

describe("the inline Plan Summary", () => {
  it("says there is no plan before a Dry Run", async () => {
    const { user } = await renderApp({ plan: null });

    await user.click(screen.getByRole("button", { name: "View plan" }));

    expect(await screen.findByText(/no Dry Run yet/i)).toBeInTheDocument();
  });

  it("shows the latest plan's Archive sets, default-routed shapes and warnings, and hides again", async () => {
    const { user } = await renderApp({ plan: fixtures.planSummary });

    await user.click(screen.getByRole("button", { name: "View plan" }));

    const plan = await screen.findByRole("region", { name: "Plan Summary" });
    expect(within(plan).getByText("{run}/{group}.zip")).toBeInTheDocument();
    expect(within(plan).getByText(/120 Archives \(rule images\)/)).toBeInTheDocument();
    expect(within(plan).getByText("misc/#.dat")).toBeInTheDocument();
    expect(within(plan).getByText("default-routed")).toBeInTheDocument();
    expect(within(plan).getByText(/above 100 MiB planned into Archives/)).toBeInTheDocument();
    expect(within(plan).getByText(/scanner-profile v3/)).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Hide plan" }));
    expect(screen.queryByRole("region", { name: "Plan Summary" })).not.toBeInTheDocument();
  });
});

describe("configuration problems", () => {
  it("shows them and a missing Data Directory above the controls", async () => {
    await renderApp({
      view: fixtures.uploadView({
        dataDirReady: false,
        problems: [{ severity: "error", keyPath: "sftp.host", message: "is required", suggestion: null, location: null }],
      }),
    });

    expect(screen.getByText(/sftp\.host/)).toBeInTheDocument();
    expect(screen.getByText(/no Data Directory/i)).toBeInTheDocument();
  });
});
