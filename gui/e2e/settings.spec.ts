import { expect, test } from "@playwright/test";

const nav = (page: import("@playwright/test").Page, name: string) =>
  page.getByRole("navigation").getByRole("button", { name, exact: true });

test("an edit is saved with the one Save and a refused value shows its problem", async ({ page }) => {
  await page.goto("/");
  await nav(page, "Settings").click();
  const port = page.getByLabel("Port", { exact: true });
  await expect(port).toHaveValue("22");

  await port.fill("0");
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await expect(page.getByRole("alert", { name: "Problems" })).toContainText("sftp.port");

  await port.fill("2222");
  await expect(page.getByText("1 unsaved change")).toBeVisible();
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await expect(page.getByText("Saved to the Machine Config.")).toBeVisible();
  await expect(page.getByRole("button", { name: "Save", exact: true })).toBeDisabled();
});

test("diagnostics are previewed before saving", async ({ page }) => {
  await page.goto("/");
  await nav(page, "Settings").click();
  await page.getByRole("button", { name: "Export diagnostics…" }).click();
  const dialog = page.getByRole("dialog", { name: "Export diagnostics" });
  await expect(dialog.getByRole("list", { name: "Included parts" })).toContainText("Configuration (masked)");
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await expect(dialog).toBeHidden();
});
