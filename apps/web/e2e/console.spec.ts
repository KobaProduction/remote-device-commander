import { expect, test as it } from "@playwright/test";

const DEVICES_ROUTE = /[/]devices$/u;
const THEME_LABEL = /theme/u;

it("starts, routes, focuses the official Button and reloads safe theme preferences", async ({
  page,
}) => {
  const errors: string[] = [];
  page.on("pageerror", (error) => {
    errors.push(error.message);
  });
  const inventoryResponse = page.waitForResponse(
    (response) => new URL(response.url()).pathname === "/api/v1/devices",
  );
  await page.goto("/");
  expect((await inventoryResponse).status()).toBe(401);
  await expect(page).toHaveURL(DEVICES_ROUTE);
  await expect(
    page.getByRole("heading", { name: "Devices", exact: true }),
  ).toBeVisible();
  await expect(page.getByRole("alert")).toContainText(
    "Authentication required",
  );
  await page.keyboard.press("Tab");
  await expect(
    page.getByRole("link", { name: "Skip to content" }),
  ).toBeFocused();
  const theme = page.getByRole("button", { name: THEME_LABEL });
  const before = await theme.textContent();
  await theme.focus();
  await page.keyboard.press("Enter");
  await expect(theme).not.toHaveText(before ?? "");
  const selected = await theme.textContent();
  await page.reload();
  await expect(page.getByRole("button", { name: THEME_LABEL })).toHaveText(
    selected ?? "",
  );
  const stored = await page.evaluate(
    () =>
      JSON.parse(localStorage.getItem("rdc.preferences") ?? "{}") as unknown,
  );
  expect(stored).toMatchObject({ version: 1 });
  expect(
    Object.keys(stored as object).sort((left, right) =>
      left.localeCompare(right),
    ),
  ).toEqual(["density", "theme", "version"]);
  expect(errors).toEqual([]);
});

it("fits a narrow viewport without horizontal overflow", async ({ page }) => {
  await page.setViewportSize({ width: 375, height: 812 });
  await page.goto("/devices");
  await expect(
    page.getByRole("heading", { name: "Devices", exact: true }),
  ).toBeVisible();
  expect(
    await page.evaluate(
      () => document.documentElement.scrollWidth <= globalThis.innerWidth,
    ),
  ).toBe(true);
});
