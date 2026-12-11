import { act, render, screen, waitFor, within } from "@testing-library/react";
import { App } from "./App";
import { renderApp } from "../test/render";

async function askedAboutHostKey() {
  const app = await renderApp();
  await app.user.click(screen.getByRole("button", { name: /upload now/i }));
  await waitFor(() => expect(app.backend.run).not.toBeNull());
  act(() => app.backend.askHostKey());
  const dialog = await screen.findByRole("dialog", { name: "Unknown host key" });
  return { ...app, dialog };
}

describe("the host-key prompt", () => {
  it("shows the server and both fingerprints", async () => {
    const { dialog } = await askedAboutHostKey();

    expect(within(dialog).getByText(/sftp\.example\.invalid/)).toBeInTheDocument();
    expect(within(dialog).getByText("SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU")).toBeInTheDocument();
    expect(within(dialog).getByText("MD5:d4:1d:8c:d9:8f:00:b2:04:e9:80:09:98:ec:f8:42:7e")).toBeInTheDocument();
  });

  it("trusting the key answers the Run and closes the prompt", async () => {
    const { backend, user, dialog } = await askedAboutHostKey();

    await user.click(within(dialog).getByRole("button", { name: /trust and continue/i }));

    expect(backend.callsOf("confirm_host_key")[0].args).toEqual({ runId: backend.runId, accept: true });
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
  });

  it("rejecting the key ends the Run with a connection failure (exit 3)", async () => {
    const { backend, user, dialog } = await askedAboutHostKey();

    await user.click(within(dialog).getByRole("button", { name: "Reject" }));

    expect(backend.callsOf("confirm_host_key")[0].args).toEqual({ runId: backend.runId, accept: false });
    expect(await screen.findByRole("status")).toHaveTextContent(/connection or sign-in failed.*exit 3/);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("shows over any screen", async () => {
    const { user, backend } = await renderApp();
    await user.click(screen.getByRole("button", { name: /upload now/i }));
    await waitFor(() => expect(backend.run).not.toBeNull());
    await user.click(within(screen.getByRole("navigation")).getByRole("button", { name: "Help" }));

    act(() => backend.askHostKey());

    expect(await screen.findByRole("dialog", { name: "Unknown host key" })).toBeInTheDocument();
  });

  it("is asked again in a reloaded window while the Run still waits", async () => {
    const { backend, unmount } = await askedAboutHostKey();
    unmount();

    render(<App />);

    expect(await screen.findByRole("dialog", { name: "Unknown host key" })).toBeInTheDocument();
    expect(backend.hostKeyPending).toBe(true);
  });
});
