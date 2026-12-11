import { screen, within } from "@testing-library/react";
import { renderApp } from "../../test/render";

async function openRestore() {
  const app = await renderApp();
  await app.user.click(within(screen.getByRole("navigation")).getByRole("button", { name: "Restore" }));
  await screen.findByRole("heading", { name: "Restore" });
  return app;
}

describe("the Restore screen", () => {
  it("verifies only (a dry run) by default and reports each failure", async () => {
    const { backend, user } = await openRestore();
    expect(screen.getByRole("checkbox", { name: /dry run/i })).toBeChecked();

    await user.type(screen.getByRole("textbox", { name: "From" }), "/backup");
    await user.type(screen.getByRole("textbox", { name: "To" }), "/restored");
    await user.click(screen.getByRole("button", { name: "Verify" }));

    expect(backend.callsOf("restore")[0].args.request).toEqual({ from: "/backup", to: "/restored", dryRun: true });
    const result = await screen.findByRole("status");
    expect(result).toHaveTextContent("2 verified");
    expect(result).toHaveTextContent("1 failed");
    expect(screen.getByText(/manifest\.json/)).toBeInTheDocument();
    expect(screen.getByText(/incomplete/i)).toBeInTheDocument();
    const failures = screen.getByRole("table", { name: "Failed files" });
    expect(within(failures).getByText("g2/img_0007.tif")).toBeInTheDocument();
    expect(within(failures).getByText("SHA-256 mismatch")).toBeInTheDocument();
  });

  it("restores when the dry run is turned off", async () => {
    const { backend, user } = await openRestore();
    await user.type(screen.getByRole("textbox", { name: "From" }), "/backup");
    await user.type(screen.getByRole("textbox", { name: "To" }), "/restored");

    await user.click(screen.getByRole("checkbox", { name: /dry run/i }));
    await user.click(screen.getByRole("button", { name: "Restore files" }));

    expect(backend.callsOf("restore")[0].args.request).toEqual({ from: "/backup", to: "/restored", dryRun: false });
    expect(await screen.findByRole("status")).toHaveTextContent("2 restored");
  });

  it("picks folders with the folder dialog", async () => {
    const { backend, user } = await openRestore();
    backend.dialog.open = "/Volumes/backup/2026-12-10";

    await user.click(screen.getByRole("button", { name: "Browse for From" }));

    expect(await screen.findByDisplayValue("/Volumes/backup/2026-12-10")).toBeInTheDocument();
    expect(backend.callsOf("plugin:dialog|open")[0].args).toMatchObject({ options: { directory: true } });
  });

  it("needs both folders", async () => {
    const { user } = await openRestore();

    expect(screen.getByRole("button", { name: "Verify" })).toBeDisabled();
    await user.type(screen.getByRole("textbox", { name: "From" }), "/backup");
    expect(screen.getByRole("button", { name: "Verify" })).toBeDisabled();
  });

  it("says why a restore could not start", async () => {
    const { backend, user } = await openRestore();
    backend.restoreResult = () => ({
      events: [],
      report: { manifest: null, restored: 0, alreadyPresent: 0, verified: 0, failed: 0, exitCode: "configError", error: "no Manifest in /backup" },
    });
    await user.type(screen.getByRole("textbox", { name: "From" }), "/backup");
    await user.type(screen.getByRole("textbox", { name: "To" }), "/restored");

    await user.click(screen.getByRole("button", { name: "Verify" }));

    expect(await screen.findByRole("alert")).toHaveTextContent("no Manifest in /backup");
  });
});
