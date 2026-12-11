import { expect, test } from "@playwright/test";

// The mock's scripted Run: three files per Source, `b/003.dat` fails.
const FAST = "/?tick=40";

test("an upload runs to the end and its failures can be found in the file table", async ({ page }) => {
  await page.goto(FAST);
  await page.getByRole("button", { name: /upload now/i }).click();

  await expect(page.getByRole("region", { name: "Uploading now" })).toBeVisible();
  await expect(page.getByRole("status")).toContainText("some files failed", { timeout: 15_000 });

  const files = page.getByRole("table", { name: "Files" });
  await page.getByRole("checkbox", { name: "Failed only" }).check();
  await page.getByRole("button", { name: "Expand all" }).click();
  await expect(files.getByText("b/003.dat")).toHaveCount(2);
  await expect(files.getByText("a/001.dat")).toHaveCount(0);
  await expect(page.getByRole("log")).toContainText("FAILED b/003.dat: permission denied");
  await expect(page.getByRole("button", { name: /upload now/i })).toBeEnabled();
});

test("only the checked Sources take part, in a Dry Run too", async ({ page }) => {
  await page.goto(FAST);
  await page.getByRole("checkbox", { name: "scanner-a" }).uncheck();
  await page.getByRole("button", { name: /dry run/i }).click();

  await expect(page.getByRole("status")).toBeVisible({ timeout: 15_000 });
  const log = page.getByRole("log");
  await expect(log).toContainText("scanner-b: found 3 files");
  await expect(log).not.toContainText("scanner-a:");
});

test("a Run can be cancelled", async ({ page }) => {
  await page.goto("/?tick=500");
  await page.getByRole("button", { name: /upload now/i }).click();
  await page.getByRole("button", { name: "Cancel" }).click();

  await expect(page.getByRole("status")).toContainText("cancelled");
});

test("the dark default theme and the light option", async ({ page }) => {
  await page.goto(FAST);
  const background = () => page.evaluate(() => getComputedStyle(document.body).backgroundColor);
  expect(await background()).toBe("rgb(25, 26, 27)");

  await page.getByRole("button", { name: "Light theme" }).click();

  await expect(page.locator("html")).toHaveAttribute("data-theme", "light");
  expect(await background()).not.toBe("rgb(25, 26, 27)");
});
