import { expect, test } from "@playwright/test";

// The mock's scripted Run: three files per Source, `b/003.dat` fails.
const FAST = "/?tick=40";

const nav = (page: import("@playwright/test").Page, name: string) =>
  page.getByRole("navigation").getByRole("button", { name, exact: true });

test("a failed file is retried from History", async ({ page }) => {
  await page.goto(FAST);
  await page.getByRole("button", { name: /upload now/i }).click();
  await expect(page.getByRole("status")).toContainText("some files failed", { timeout: 15_000 });

  await nav(page, "History").click();
  const runs = page.getByRole("table", { name: "Runs" });
  await expect(runs.getByRole("row")).toHaveCount(6);
  await runs.getByRole("row").nth(1).getByRole("button", { name: "Report" }).click();
  await expect(page.getByRole("table", { name: "Report" })).toContainText("permission denied");
  await runs.getByRole("row").nth(1).getByRole("button", { name: /^Retry 2 failed$/ }).click();

  await expect(page.getByRole("heading", { name: "Upload" })).toBeVisible();
  await expect(page.getByRole("status")).toContainText("everything delivered", { timeout: 15_000 });
  await expect(page.getByRole("log")).toContainText("uploaded b/003.dat");
});

test("an unknown host key is asked about and trusting it lets the Run go on", async ({ page }) => {
  await page.goto(`${FAST}&hostkey=1`);
  await page.getByRole("button", { name: /upload now/i }).click();

  const dialog = page.getByRole("dialog", { name: "Unknown host key" });
  await expect(dialog).toContainText("SHA256:");
  await dialog.getByRole("button", { name: /trust and continue/i }).click();

  await expect(dialog).toBeHidden();
  await expect(page.getByRole("status")).toContainText("some files failed", { timeout: 15_000 });
});

test("rejecting an unknown host key stops the Run with exit 3", async ({ page }) => {
  await page.goto(`${FAST}&hostkey=1`);
  await page.getByRole("button", { name: /upload now/i }).click();

  await page.getByRole("dialog", { name: "Unknown host key" }).getByRole("button", { name: "Reject" }).click();

  await expect(page.getByRole("status")).toContainText("exit 3");
});

test("a restore dry run reports what it verified", async ({ page }) => {
  await page.goto(FAST);
  await nav(page, "Restore").click();
  await page.getByRole("textbox", { name: "From" }).fill("/backup");
  await page.getByRole("textbox", { name: "To" }).fill("/restored");
  await page.getByRole("button", { name: "Verify" }).click();

  await expect(page.getByRole("status")).toContainText("2 verified");
  await expect(page.getByRole("table", { name: "Failed files" })).toContainText("SHA-256 mismatch");
});

test("Help shows the documentation topics and the version", async ({ page }) => {
  await page.goto(FAST);
  await nav(page, "Help").click();

  await expect(page.getByText("SftpUploader version 2026.12.0")).toBeVisible();
  await page.getByRole("list", { name: "Topics" }).getByRole("button", { name: "First launch" }).click();
  await expect(page.getByRole("article").getByRole("heading", { name: "First launch", level: 1 })).toBeVisible();
});
