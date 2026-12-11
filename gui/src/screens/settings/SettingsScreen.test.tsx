import { act, screen, waitFor, within } from "@testing-library/react";
import { emit } from "@tauri-apps/api/event";
import type { SettingsEdit_Deserialize } from "../../ipc/bindings";
import { s3Source } from "../../ipc/mock/settingsMock";
import { renderApp } from "../../test/render";

async function openSettings() {
  const app = await renderApp();
  await app.user.click(within(screen.getByRole("navigation")).getByRole("button", { name: "Settings" }));
  await screen.findByRole("heading", { name: "Settings" });
  await screen.findByLabelText("Port");
  return app;
}

const savedEdits = (backend: Awaited<ReturnType<typeof openSettings>>["backend"], n = 0) =>
  backend.callsOf("save_settings")[n].args.edits as SettingsEdit_Deserialize[];

describe("the Settings screen", () => {
  it("saves every edit with one Save and reports where it went", async () => {
    const { backend, user } = await openSettings();
    const save = screen.getByRole("button", { name: "Save" });
    expect(save).toBeDisabled();

    await user.clear(screen.getByLabelText("Port"));
    await user.type(screen.getByLabelText("Port"), "2222");
    await user.selectOptions(screen.getByLabelText("Log file level"), "debug");
    expect(screen.getByText("2 unsaved changes")).toBeInTheDocument();
    await user.click(save);

    expect(backend.callsOf("save_settings")).toHaveLength(1);
    expect(savedEdits(backend)).toEqual([
      { op: "set", key: "sftp.port", value: 2222 },
      { op: "set", key: "logging.level", value: "debug" },
    ]);
    expect(await screen.findByText("Saved to the Machine Config.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    expect(screen.getByLabelText("Port")).toHaveValue(2222);
  });

  it("discard drops every pending edit", async () => {
    const { backend, user } = await openSettings();
    await user.clear(screen.getByLabelText("Host"));
    await user.type(screen.getByLabelText("Host"), "other.example.invalid");
    await user.click(screen.getByRole("button", { name: "Discard" }));
    expect(screen.getByLabelText("Host")).toHaveValue("sftp.example.invalid");
    expect(backend.callsOf("save_settings")).toHaveLength(0);
  });

  it("shows the problems of a refused save and keeps the edits", async () => {
    const { user } = await openSettings();
    await user.clear(screen.getByLabelText("Port"));
    await user.type(screen.getByLabelText("Port"), "0");
    await user.click(screen.getByRole("button", { name: "Save" }));

    const problems = await screen.findByRole("alert", { name: "Problems" });
    expect(within(problems).getByText("sftp.port")).toBeInTheDocument();
    expect(problems).toHaveTextContent("must be between 1 and 65535");
    expect(screen.getByText("Not saved: fix the errors below.")).toBeInTheDocument();
    expect(screen.getByLabelText("Port")).toHaveValue(0);
  });

  it("shows locked settings as not editable", async () => {
    await openSettings();
    await userOpensMore();
    const parallel = screen.getByLabelText("upload.max_parallel_uploads");
    expect(parallel).toBeDisabled();
    expect(screen.getByText("locked by SFTPUPLOADER_UPLOAD__MAX_PARALLEL_UPLOADS")).toBeInTheDocument();
  });

  it("with a read-only Machine Config, edits are overrides with the machine value and a revert", async () => {
    const { backend, user } = await renderAppWith((b) => {
      b.settings.view.machineConfigWritable = false;
      for (const s of b.settings.view.settings) if (s.editTarget === "machine") s.editTarget = "user";
    });
    expect(screen.getByText("read-only for this account")).toBeInTheDocument();
    await user.clear(screen.getByLabelText("Port"));
    await user.type(screen.getByLabelText("Port"), "2222");
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByText("Saved to your overrides.")).toBeInTheDocument();

    expect(await screen.findByText("your override")).toBeInTheDocument();
    expect(screen.getByText("22")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Revert" }));
    expect(screen.getByLabelText("Port")).toHaveValue(22);
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(savedEdits(backend, 1)).toEqual([{ op: "revert", key: "sftp.port" }]);
  });

  it("adds and removes Sources in the one batch", async () => {
    const { backend, user } = await openSettings();
    const add = screen.getByRole("group", { name: "Add Source" });
    await user.type(within(add).getByLabelText("New Source name"), "beta");
    await user.type(within(add).getByLabelText("New Source folder"), "/data/beta");
    await user.type(within(add).getByLabelText("New Source remote path"), "beta");
    await user.click(within(add).getByRole("button", { name: "Add" }));
    expect(screen.getByRole("group", { name: "New Source beta" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Remove scans" }));
    expect(screen.getByText("removed on save")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(savedEdits(backend)).toEqual([
      { op: "removeSource", name: "scans" },
      { op: "addSource", name: "beta", fields: { directory: "/data/beta", remote_path: "beta" } },
    ]);
    expect(await screen.findByRole("group", { name: "Source beta" })).toBeInTheDocument();
    expect(screen.queryByRole("group", { name: "Source scans" })).not.toBeInTheDocument();
  });

  it("adds an S3 Source by its bucket", async () => {
    const { backend, user } = await openSettings();
    const add = screen.getByRole("group", { name: "Add Source" });
    await user.type(within(add).getByLabelText("New Source name"), "raw");
    await user.selectOptions(within(add).getByLabelText("New Source type"), "s3");
    expect(within(add).queryByLabelText("New Source folder")).not.toBeInTheDocument();
    await user.type(within(add).getByLabelText("New Source bucket"), "incoming");
    await user.click(within(add).getByRole("button", { name: "Add" }));

    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(savedEdits(backend)).toEqual([{ op: "addSource", name: "raw", fields: { type: "s3", bucket: "incoming" } }]);
  });

  it("edits a directory Source's ignore lists, scan settings and Post-upload Move", async () => {
    const { backend, user } = await openSettings();
    const scans = screen.getByRole("group", { name: "Source scans" });

    await user.type(within(scans).getByLabelText("Ignore files"), "Thumbs.db");
    await user.type(within(scans).getByLabelText("Ignore patterns"), "\\.bak$\n\\.old$");
    await user.type(within(scans).getByLabelText("Minimum file age (s)"), "600");
    await user.selectOptions(within(scans).getByLabelText("After success"), "move");
    await user.type(within(scans).getByLabelText("After success: target folder"), "/data/done");
    expect(within(scans).queryByLabelText("After success: target bucket")).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Save" }));

    expect(savedEdits(backend)).toEqual([
      { op: "set", key: "source[scans].scan.min_file_age_seconds", value: 600 },
      { op: "set", key: "source[scans].after_upload.on_success", value: { action: "move", path: "/data/done" } },
      { op: "setItems", layer: "machine", key: "source[scans].ignore.files", items: ["Thumbs.db"] },
      { op: "setItems", layer: "machine", key: "source[scans].ignore.patterns", items: ["\\.bak$", "\\.old$"] },
    ]);
  });

  it("shows an S3 Source's bucket settings instead of a local folder", async () => {
    const { user } = await renderAppWith((backend) => {
      backend.settings.view.sources.push(s3Source("raw"));
    });
    const raw = screen.getByRole("group", { name: "Source raw" });

    for (const label of ["Endpoint", "Bucket", "Prefix", "Region", "Path-style addressing"]) {
      expect(within(raw).getByLabelText(label)).toBeInTheDocument();
    }
    expect(within(raw).queryByLabelText("Local folder")).not.toBeInTheDocument();
    await user.selectOptions(within(raw).getByLabelText("After failure"), "move");
    expect(within(raw).getByLabelText("After failure: target bucket")).toBeInTheDocument();
    expect(within(raw).getByLabelText("After failure: target prefix")).toBeInTheDocument();
    expect(within(raw).queryByLabelText("After failure: target folder")).not.toBeInTheDocument();
  });

  it("edits rules per layer with a live match count", async () => {
    const { backend, user } = await openSettings();
    const scans = screen.getByRole("group", { name: "Source scans" });
    const machine = within(scans).getByRole("group", { name: "Machine rules" });
    await user.click(within(machine).getByRole("button", { name: "+ Add rule" }));
    const patterns = within(machine).getAllByLabelText("Rule pattern");
    await user.type(patterns[1], "\\.bak$");
    await waitFor(() => expect(within(machine).getAllByText("matches 7 of 120 files")).toHaveLength(2));
    expect(backend.callsOf("test_pattern").map((c) => c.args)).toContainEqual({ source: "scans", key: "source[scans].rules", pattern: "\\.bak$" });

    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(savedEdits(backend)).toEqual([
      {
        op: "setItems",
        layer: "machine",
        key: "source[scans].rules",
        items: [
          { kind: "ignore", pattern: "\\.tmp$" },
          { kind: "ignore", pattern: "\\.bak$" },
        ],
      },
    ]);
  });

  it("reports pattern dialect errors", async () => {
    const { user } = await openSettings();
    const scans = screen.getByRole("group", { name: "Source scans" });
    const yours = within(scans).getByRole("group", { name: "Your rules" });
    await user.click(within(yours).getByRole("button", { name: "+ Add rule" }));
    await user.type(within(yours).getByLabelText("Rule pattern"), "a(?=b)");
    expect(await within(yours).findByText(/lookaround is not supported/)).toBeInTheDocument();
  });

  it("edits a profile with the one Save; creates, duplicates, exports and deletes", async () => {
    const { backend, user } = await openSettings();
    const table = screen.getByRole("table", { name: "Packaging profiles" });
    expect(within(table).getByText("v3")).toBeInTheDocument();
    expect(within(table).getByText("scans")).toBeInTheDocument();

    await user.click(within(table).getByRole("button", { name: "Edit cameras" }));
    const editor = screen.getByRole("group", { name: "Profile cameras" });
    await user.clear(within(editor).getByLabelText("Large-file warning (MiB)"));
    await user.type(within(editor).getByLabelText("Large-file warning (MiB)"), "250");
    expect(within(editor).getByText("v3 → v4 on save")).toBeInTheDocument();
    expect(within(editor).getByRole("button", { name: "Delete" })).toBeDisabled();
    await user.click(screen.getByRole("button", { name: "Save" }));
    const edit = savedEdits(backend)[0];
    expect(edit).toMatchObject({ op: "saveProfile", folder: "machine", profile: { name: "cameras", largeFileWarnMib: 250 } });
    expect(await within(table).findByText("v4")).toBeInTheDocument();

    backend.dialog.save = "/tmp/cameras.toml";
    await user.click(within(screen.getByRole("group", { name: "Profile cameras" })).getByRole("button", { name: "Export…" }));
    await waitFor(() => expect(backend.settings.exportedTo).toBe("/tmp/cameras.toml"));

    await user.type(screen.getByLabelText("Copy name"), "mine");
    await user.click(screen.getByRole("button", { name: "Duplicate" }));
    expect(await within(table).findByText("mine")).toBeInTheDocument();
    expect(backend.callsOf("duplicate_profile")[0].args).toEqual({ name: "cameras", newName: "mine" });

    await user.type(screen.getByLabelText("New profile name"), "fresh");
    await user.click(screen.getByRole("button", { name: "+ New profile" }));
    expect(within(table).getByText("new")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(savedEdits(backend, 1)).toEqual([
      {
        op: "saveProfile",
        folder: "user",
        profile: { name: "fresh", groupPattern: null, runPattern: null, compressPatterns: [], largeFileWarnMib: null, rules: [], maskPatterns: [] },
      },
    ]);
  });

  it("imports a profile file and shows why an invalid one is refused", async () => {
    const { backend, user } = await openSettings();
    backend.dialog.open = "/tmp/broken.toml";
    await user.click(screen.getByRole("button", { name: "Import…" }));
    expect(await screen.findByText(/the packaging profile is invalid/)).toBeInTheDocument();

    backend.dialog.open = "/tmp/archive.toml";
    await user.click(screen.getByRole("button", { name: "Import…" }));
    expect(await screen.findByText("Profile imported into your own profiles.")).toBeInTheDocument();
    expect(await within(screen.getByRole("table", { name: "Packaging profiles" })).findByText("archive")).toBeInTheDocument();
  });

  it("sets and clears Secrets without ever showing a value", async () => {
    const { backend, user } = await openSettings();
    const secrets = await screen.findByRole("table", { name: "Secrets" });
    await within(secrets).findByText("SFTPUPLOADER_SFTP_PASSWORD");
    await user.click(within(secrets).getByRole("button", { name: "Set SFTPUPLOADER_SFTP_PASSWORD" }));
    const input = within(secrets).getByLabelText("New value for SFTPUPLOADER_SFTP_PASSWORD");
    expect(input).toHaveAttribute("type", "password");
    await user.type(input, "s3cr3t-value");
    await user.click(within(secrets).getByRole("button", { name: "Save secret" }));

    expect(backend.settings.received).toEqual({ SFTPUPLOADER_SFTP_PASSWORD: "s3cr3t-value" });
    expect(await screen.findByText("SFTPUPLOADER_SFTP_PASSWORD saved.")).toBeInTheDocument();
    expect(await within(secrets).findByText("set")).toBeInTheDocument();
    expect(document.body).not.toHaveTextContent("s3cr3t-value");
    expect(backend.callsOf("save_settings")).toHaveLength(0);

    await user.click(within(secrets).getByRole("button", { name: "Clear SFTPUPLOADER_SFTP_PASSWORD" }));
    await waitFor(() => expect(within(secrets).getAllByText("not set")).toHaveLength(2));
  });

  it("opens the log folder and exports diagnostics after a preview", async () => {
    const { backend, user } = await openSettings();
    await user.click(screen.getByRole("button", { name: "Open log folder" }));
    expect(backend.callsOf("open_log_folder")).toHaveLength(1);

    await user.click(screen.getByRole("button", { name: "Export diagnostics…" }));
    const dialog = await screen.findByRole("dialog", { name: "Export diagnostics" });
    const parts = await within(dialog).findByRole("list", { name: "Included parts" });
    expect(within(parts).getByText("Configuration (masked)")).toBeInTheDocument();
    expect(within(dialog).getByText(/a known identifier was still found/)).toBeInTheDocument();

    backend.dialog.save = "/tmp/diag.json";
    await user.click(within(dialog).getByRole("button", { name: "Save bundle…" }));
    expect(await within(dialog).findByRole("status")).toHaveTextContent("/tmp/diag.json");
    expect(backend.settings.exportedTo).toBe("/tmp/diag.json");
    expect(backend.callsOf("diagnostics_preview")).toHaveLength(1);
    await user.click(within(dialog).getByRole("button", { name: "Close" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });
});

describe("Test connection", () => {
  it("connects once to the saved Destination and says how", async () => {
    const { backend, user } = await openSettings();
    await user.click(screen.getByRole("button", { name: "Test connection" }));

    expect(backend.callsOf("test_connection")).toHaveLength(1);
    const result = await screen.findByRole("status", { name: "Connection" });
    expect(result).toHaveTextContent("connected to sftp.example.invalid:22 (key exchange mlkem768x25519-sha256, post-quantum hybrid)");
  });

  it("shows why it failed and the host key an unpinned server presents", async () => {
    const { user } = await renderAppWith((backend) => {
      backend.settings.connectionTest = {
        ok: false,
        message: "cannot connect to sftp.example.invalid:22: the server's host key is not pinned",
        presentedHostKey: "SHA256:c2VydmVyLWtleS1mb3ItdGVzdHM",
      };
    });
    await user.click(screen.getByRole("button", { name: "Test connection" }));

    const result = await screen.findByRole("status", { name: "Connection" });
    expect(result).toHaveTextContent("the server's host key is not pinned");
    expect(result).toHaveTextContent("SHA256:c2VydmVyLWtleS1mb3ItdGVzdHM");
    expect(result).toHaveClass("bad");
  });

  it("says unsaved changes are not part of the test", async () => {
    const { user } = await openSettings();
    await user.clear(screen.getByLabelText("Port"));
    await user.type(screen.getByLabelText("Port"), "2222");
    await user.click(screen.getByRole("button", { name: "Test connection" }));
    const result = await screen.findByRole("status", { name: "Connection" });
    expect(result).toHaveTextContent("saved settings");
  });
});

describe("the internal-error dialog", () => {
  it("appears on the backend's internal-error event and offers a diagnostics export", async () => {
    const { user } = await renderApp();
    await act(() => emit("internal-error", { message: "index out of bounds" }));
    const dialog = await screen.findByRole("alertdialog", { name: "Internal error" });
    expect(within(dialog).getByText("index out of bounds")).toBeInTheDocument();
    await user.click(within(dialog).getByRole("button", { name: "Export diagnostics…" }));
    expect(await screen.findByRole("dialog", { name: "Export diagnostics" })).toBeInTheDocument();
  });
});

async function userOpensMore() {
  const summary = screen.getByText("More settings");
  summary.closest("details")!.open = true;
}

async function renderAppWith(setup: (backend: import("../../ipc/mock/backend").MockBackend) => void) {
  const { MockBackend } = await import("../../ipc/mock/backend");
  const backend = new MockBackend();
  setup(backend);
  const app = await renderApp(backend);
  await app.user.click(within(screen.getByRole("navigation")).getByRole("button", { name: "Settings" }));
  await screen.findByLabelText("Port");
  return app;
}
