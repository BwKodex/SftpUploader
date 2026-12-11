import { screen, waitFor, within } from "@testing-library/react";
import { renderApp } from "../../test/render";

async function openHelp() {
  const app = await renderApp();
  await app.user.click(within(screen.getByRole("navigation")).getByRole("button", { name: "Help" }));
  await screen.findByRole("heading", { name: "Help" });
  return app;
}

describe("the Help screen", () => {
  it("shows the version and opens the releases page", async () => {
    const { backend, user } = await openHelp();

    expect(await screen.findByText(/version 2026\.12\.0/i, { selector: "p" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /releases/i }));

    await waitFor(() => expect(backend.callsOf("open_releases_page")).toHaveLength(1));
    expect(screen.getByRole("button", { name: /releases/i })).toHaveAttribute(
      "title",
      "https://github.com/BwKodex/SftpUploader/releases",
    );
  });

  it("has topics from the documentation", async () => {
    const { user } = await openHelp();
    const topics = screen.getByRole("list", { name: "Topics" });
    expect(within(topics).getAllByRole("button").map((b) => b.textContent)).toEqual([
      "Using SftpUploader",
      "First launch",
      "Scheduling uploads",
      "SFTP compatibility",
    ]);

    await user.click(within(topics).getByRole("button", { name: "Scheduling uploads" }));

    const topic = screen.getByRole("article");
    expect(within(topic).getByRole("heading", { level: 1, name: "Scheduling uploads" })).toBeInTheDocument();
    expect(within(topic).getByRole("heading", { name: "Exit codes and logs" })).toBeInTheDocument();
  });

  it("explains the host-key prompt", async () => {
    await openHelp();

    expect(screen.getByRole("article")).toHaveTextContent(/host key/i);
  });
});
