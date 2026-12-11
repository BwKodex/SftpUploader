import { act, screen, waitFor, within } from "@testing-library/react";
import { renderApp } from "../../test/render";
import * as fixtures from "../../ipc/mock/fixtures";
import type { MockOptions } from "../../ipc/mock/backend";

async function openHistory(options: MockOptions = {}) {
  const app = await renderApp(options);
  await app.user.click(within(screen.getByRole("navigation")).getByRole("button", { name: "History" }));
  await screen.findByRole("table", { name: "Runs" });
  return app;
}

const runRows = () => within(screen.getByRole("table", { name: "Runs" })).getAllByRole("row").slice(1);
const rowOf = (runId: string) => {
  const row = runRows().find((r) => r.dataset.runId === runId);
  if (!row) throw new Error(`no row for ${runId}`);
  return row;
};

describe("the Run list", () => {
  it("lists every Run newest first, including other accounts' and the scheduler's", async () => {
    await openHistory();

    const rows = runRows();
    expect(rows.map((r) => r.dataset.runId)).toEqual([fixtures.RUN.running, fixtures.RUN.failed, fixtures.RUN.scheduler, fixtures.RUN.ok]);
    expect(within(rows[0]).getByText(/scheduler-account/)).toBeInTheDocument();
    expect(within(rows[0]).getByText("running")).toBeInTheDocument();
    expect(within(rows[1]).getByText("some files failed")).toBeInTheDocument();
    expect(within(rows[2]).getByText("abandoned")).toBeInTheDocument();
  });

  it("says why there is no history without a Data Directory", async () => {
    const app = await renderApp();
    app.backend.historyError = { code: "dataDirMissing", message: "no Data Directory at /srv/sftpuploader" };
    await app.user.click(within(screen.getByRole("navigation")).getByRole("button", { name: "History" }));

    expect(await screen.findByRole("alert")).toHaveTextContent("no Data Directory at /srv/sftpuploader");
  });

  it("asks another process's running Run to cancel", async () => {
    const { backend, user } = await openHistory();

    await user.click(within(rowOf(fixtures.RUN.running)).getByRole("button", { name: "Request cancel" }));

    expect(backend.callsOf("request_cancel")[0].args).toEqual({ runId: fixtures.RUN.running });
    expect(await screen.findByText(/asked to cancel/i)).toBeInTheDocument();
  });
});

describe("retry of failed files", () => {
  it("is offered only on finished Runs with failures", async () => {
    await openHistory();

    expect(within(rowOf(fixtures.RUN.failed)).getByRole("button", { name: "Retry 2 failed" })).toBeEnabled();
    expect(within(rowOf(fixtures.RUN.ok)).queryByRole("button", { name: /retry/i })).not.toBeInTheDocument();
    expect(within(rowOf(fixtures.RUN.running)).queryByRole("button", { name: /retry/i })).not.toBeInTheDocument();
  });

  it("starts a new Run limited to those files and shows it on Upload", async () => {
    const { backend, user } = await openHistory();

    await user.click(within(rowOf(fixtures.RUN.failed)).getByRole("button", { name: "Retry 2 failed" }));

    expect(backend.callsOf("retry_failed")[0].args).toMatchObject({ runId: fixtures.RUN.failed });
    expect(await screen.findByRole("heading", { name: "Upload" })).toBeInTheDocument();
    act(() => backend.finish({ totals: { succeeded: 2 } }));
    expect(await screen.findByRole("status")).toHaveTextContent("everything delivered");
  });

  it("is not offered while a Run is going", async () => {
    const { backend, user } = await renderApp();
    await user.click(screen.getByRole("button", { name: /upload now/i }));
    await waitFor(() => expect(backend.run).not.toBeNull());
    await user.click(within(screen.getByRole("navigation")).getByRole("button", { name: "History" }));
    await screen.findByRole("table", { name: "Runs" });

    expect(within(rowOf(fixtures.RUN.failed)).getByRole("button", { name: "Retry 2 failed" })).toBeDisabled();
  });
});

describe("the local per-file Report", () => {
  it("opens for a Run and filters to failures", async () => {
    const { user } = await openHistory();

    await user.click(within(rowOf(fixtures.RUN.failed)).getByRole("button", { name: "Report" }));
    const report = await screen.findByRole("table", { name: "Report" });
    expect(within(report).getAllByRole("row")).toHaveLength(4);
    expect(screen.getByText(/never leaves this machine/i)).toBeInTheDocument();

    await user.click(screen.getByRole("checkbox", { name: "Failed only" }));

    const rows = within(report).getAllByRole("row").slice(1);
    expect(rows).toHaveLength(2);
    expect(within(rows[0]).getByText("g1/img_0002.tif")).toBeInTheDocument();
    expect(within(rows[0]).getByText("upload failed: permission denied")).toBeInTheDocument();
  });

  it("of a running Run shows what it is uploading now and follows it about once a second", async () => {
    const { backend, user } = await openHistory();
    backend.fileProgress[fixtures.RUN.running] = [{ source: "scans", path: "g2/img_0007.tif", outcome: "uploading", reason: null, bytesSent: null }];

    await user.click(within(rowOf(fixtures.RUN.running)).getByRole("button", { name: "Report" }));
    const report = await screen.findByRole("table", { name: "Report" });
    expect(await within(report).findByText("g2/img_0007.tif")).toBeInTheDocument();
    expect(within(report).getByText("uploading")).toBeInTheDocument();

    backend.fileProgress[fixtures.RUN.running] = [{ source: "scans", path: "g2/img_0008.tif", outcome: "uploading", reason: null, bytesSent: null }];
    expect(await within(report).findByText("g2/img_0008.tif", {}, { timeout: 2500 })).toBeInTheDocument();
    expect(within(report).queryByText("g2/img_0007.tif")).not.toBeInTheDocument();
  });

  it("of a finished Run is not polled", async () => {
    const { backend, user } = await openHistory();
    await user.click(within(rowOf(fixtures.RUN.failed)).getByRole("button", { name: "Report" }));
    await screen.findByRole("table", { name: "Report" });
    await act(() => new Promise((r) => setTimeout(r, 1200)));
    expect(backend.callsOf("list_file_progress")).toHaveLength(0);
  });
});

describe("Plan Summary export", () => {
  it("writes the latest Dry Run's summary where the user picks", async () => {
    const { backend, user } = await openHistory({ plan: fixtures.planSummary });
    backend.dialog.save = "/home/operator/plan.json";

    await user.click(screen.getByRole("button", { name: "Export Plan Summary" }));

    await waitFor(() => expect(backend.callsOf("export_plan_summary")).toHaveLength(1));
    expect(backend.callsOf("export_plan_summary")[0].args).toEqual({ path: "/home/operator/plan.json" });
    expect(await screen.findByText(/exported to \/home\/operator\/plan\.json/i)).toBeInTheDocument();
  });

  it("does nothing when the save dialog is cancelled", async () => {
    const { backend, user } = await openHistory({ plan: fixtures.planSummary });

    await user.click(screen.getByRole("button", { name: "Export Plan Summary" }));

    await waitFor(() => expect(backend.callsOf("plugin:dialog|save")).toHaveLength(1));
    expect(backend.callsOf("export_plan_summary")).toHaveLength(0);
  });

  it("needs a Dry Run first", async () => {
    await openHistory();

    expect(await screen.findByRole("button", { name: "Export Plan Summary" })).toBeDisabled();
    expect(screen.getByText(/no dry run yet/i)).toBeInTheDocument();
  });
});
