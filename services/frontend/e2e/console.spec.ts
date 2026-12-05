import { expect, test as it } from "@playwright/test";

const HOME_ROUTE = /[/]$/u;
const THEME_LABEL = /^Theme:/u;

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
  await expect(page).toHaveURL(HOME_ROUTE);
  await expect(
    page.getByRole("heading", { name: "Devices", exact: true }),
  ).toBeVisible();
  await expect(
    page.getByRole("heading", { name: "Sign in to Remote Device Commander" }),
  ).toBeVisible();
  await expect(page.locator("link[rel=icon]")).toHaveAttribute(
    "href",
    "/logo.svg",
  );
  const asset = await page.request.get("/logo.svg");
  expect(asset.ok()).toBe(true);
  expect(asset.headers()["content-type"]).toContain("image/svg+xml");
  expect(await asset.text()).toContain('fill-rule="evenodd"');
  const marks = page.locator(".brand-mark");
  await expect(marks).toHaveCount(2);
  for (const mark of await marks.all()) {
    await expect(mark).toBeVisible();
    await expect(mark).toHaveAttribute("src", "/logo.svg");
  }
  await page.keyboard.press("Tab");
  await expect(
    page.getByRole("link", { name: "Skip to content" }),
  ).toBeFocused();
  const theme = page.getByRole("button", { name: THEME_LABEL });
  const before = await theme.getAttribute("aria-label");
  await expect(theme.locator("svg")).toHaveCount(1);
  await expect(theme).toHaveText("");
  await theme.focus();
  await page.keyboard.press("Enter");
  await expect(theme).not.toHaveAttribute("aria-label", before ?? "");
  const selected = await theme.getAttribute("aria-label");
  await page.reload();
  await expect(page.getByRole("button", { name: THEME_LABEL })).toHaveAttribute(
    "aria-label",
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

it("renders callback errors and retries inside the console on desktop and phone", async ({
  page,
}) => {
  await page.route("**/auth/me", (route) =>
    route.fulfill({ status: 401, body: "" }),
  );
  await page.route("**/auth/login", (route) =>
    route.fulfill({
      status: 303,
      headers: { location: "/devices?auth_error=unavailable" },
    }),
  );
  await page.goto("/devices");
  await page.getByRole("button", { name: "Sign in", exact: true }).click();
  await expect(page.getByRole("alert")).toContainText(
    "Sign-in could not be completed",
  );
  await expect(page.getByRole("alert")).toContainText("identity service");
  await expect(
    page.getByRole("button", { name: "Try again", exact: true }),
  ).toBeVisible();
  await page.setViewportSize({ width: 375, height: 812 });
  await expect(
    page.getByRole("button", { name: "Try again", exact: true }),
  ).toBeVisible();
  expect(
    await page.evaluate(
      () => document.documentElement.scrollWidth <= globalThis.innerWidth,
    ),
  ).toBe(true);
  await page.goto("/devices?auth_error=unrecognized-provider-payload");
  await expect(
    page.getByRole("button", { name: "Sign in", exact: true }),
  ).toBeVisible();
  await expect(page.getByRole("alert")).toHaveCount(0);
  await expect(page.locator("body")).not.toContainText(
    "unrecognized-provider-payload",
  );
});

it("shows disabled OIDC as a configuration state using the real callback route", async ({
  page,
}) => {
  await page.goto("/auth/callback");
  await expect(
    page.getByRole("heading", { name: "Sign in to Remote Device Commander" }),
  ).toBeVisible();
  await expect(
    page.getByText(
      "Browser sign-in is not configured. Contact your administrator.",
    ),
  ).toBeVisible();
  await expect(
    page.getByRole("button", { name: "Sign in", exact: true }),
  ).toHaveCount(0);
});
