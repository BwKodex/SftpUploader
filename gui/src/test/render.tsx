import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { App } from "../app/App";
import { MockBackend } from "../ipc/mock/backend";
import type { MockOptions } from "../ipc/mock/backend";

/** Renders the whole app over a freshly installed mock backend. */
export async function renderApp(options: MockOptions | MockBackend = {}) {
  const backend = options instanceof MockBackend ? options : new MockBackend(options);
  backend.install();
  const user = userEvent.setup();
  const view = render(<App />);
  // The shell is ready once the Upload screen has its Sources.
  await screen.findByRole("heading", { name: "Upload" });
  return { backend, user, ...view };
}
