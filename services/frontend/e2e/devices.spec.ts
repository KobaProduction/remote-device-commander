import { expect, test as it, type Page } from "@playwright/test";

const DEVICE = "00000000-0000-4000-8000-000000000001";
const DATE = "2026-12-05T00:00:00.000Z";
const CSRF = "a".repeat(43);
const device = {
  device_uuid: DEVICE,
  label: "Fixture workstation",
  platform: { os: "linux", architecture: "x86_64" },
  enrollment_status: "approved",
  connectivity: "online",
  last_seen_at: DATE,
  connection_generation: "1",
  capabilities: { terminal: true, files: true, http_proxy: false },
};
const entry = {
  id: "00000000-0000-4000-8000-000000000002",
  recorded_at: DATE,
  device_uuid: DEVICE,
  kind: "mcp.start_process",
  outcome: "ok",
  duration_ms: "23",
};
const devices = [
  device,
  ...Array.from({ length: 19 }, (_, index) => ({
    ...device,
    device_uuid: `00000000-0000-4000-8000-${(index + 10).toString(16).padStart(12, "0")}`,
    label: `Fixture node ${index + 2}`,
    connectivity: index % 2 === 0 ? "offline" : "online",
    capabilities:
      index % 2 === 0
        ? { terminal: false, files: false, http_proxy: false }
        : device.capabilities,
  })),
  {
    ...device,
    device_uuid: "00000000-0000-4000-8000-000000000003",
    label: "Second page workstation",
  },
];
const activities = [
  ...Array.from({ length: 20 }, (_, index) => ({
    ...entry,
    id: `00000000-0000-4000-9000-${(index + 1).toString(16).padStart(12, "0")}`,
  })),
  { ...entry, kind: "mcp.list_sessions" },
];
function paged<T>(records: T[], query: URLSearchParams) {
  const offset = Number(query.get("cursor") ?? "0");
  const limit = Number(query.get("limit") ?? "20");
  return {
    items: records.slice(offset, offset + limit),
    total: String(records.length),
    next_cursor:
      offset + limit < records.length ? String(offset + limit) : null,
  };
}
async function fixture(page: Page): Promise<void> {
  let authenticated = true;
  await page.route("**/auth/me", (route) =>
    authenticated
      ? route.fulfill({
          json: {
            issuer: "https://fixture.invalid",
            subject: "fixture",
            display_name: "Test account",
            csrf_token: CSRF,
          },
        })
      : route.fulfill({ status: 401 }),
  );
  await page.route("**/auth/logout", (route) => {
    authenticated = false;
    return route.fulfill({ status: 204 });
  });
  await page.route("**/api/v1/devices?**", (route) => {
    if (!authenticated) {
      return route.fulfill({ status: 401 });
    }
    const query = new URL(route.request().url()).searchParams;
    return route.fulfill({ json: paged(devices, query) });
  });
  await page.route("**/api/v1/activity?**", (route) => {
    const query = new URL(route.request().url()).searchParams;
    return route.fulfill({ json: paged(activities, query) });
  });
}

it.use({ timezoneId: "America/New_York", locale: "en-US" });
it("navigates device pages, device activity, local time and account controls", async ({
  page,
}, testInfo) => {
  await fixture(page);
  await page.goto("/");
  await expect(
    page.getByRole("heading", { name: "Fixture workstation" }),
  ).toBeVisible();
  await expect(
    page.locator("header").first().getByRole("button", { name: "Sign out" }),
  ).toBeVisible();
  await expect(
    page.locator("main").getByRole("button", { name: "Sign out" }),
  ).toHaveCount(0);
  await expect(page.locator("article time").first()).toContainText(
    "Dec 4, 2026",
  );
  await expect(page.getByText("21 registered to your account")).toBeVisible();
  await expect(page.getByText("Page 1 of 2")).toBeVisible();
  await expect(page.locator("article")).toHaveCount(20);
  await page.screenshot({
    path: testInfo.outputPath("devices-desktop.jpg"),
    type: "jpeg",
    quality: 65,
  });
  await page.getByRole("button", { name: "Next", exact: true }).click();
  await expect(
    page.getByRole("heading", { name: "Second page workstation" }),
  ).toBeVisible();
  await expect(
    page.getByRole("heading", { name: "Fixture workstation" }),
  ).toHaveCount(0);
  await page.getByRole("button", { name: "Previous", exact: true }).click();
  await expect(
    page.getByRole("heading", { name: "Fixture workstation" }),
  ).toBeVisible();
  const activityRequest = page.waitForRequest(
    (request) => new URL(request.url()).pathname === "/api/v1/activity",
  );
  await page
    .locator("article")
    .filter({ hasText: "Fixture workstation" })
    .getByRole("button", { name: "Activity" })
    .click();
  expect(
    new URL((await activityRequest).url()).searchParams.get("device_uuid"),
  ).toBe(DEVICE);
  await expect(
    page.getByRole("heading", { name: "Fixture workstation activity" }),
  ).toBeVisible();
  await expect(page.locator("table time").first()).toContainText("Dec 4, 2026");
  await expect(page.locator("tbody tr")).toHaveCount(20);
  await page.screenshot({
    path: testInfo.outputPath("activity-desktop.jpg"),
    type: "jpeg",
    quality: 65,
  });
  await page.getByRole("button", { name: "Next", exact: true }).click();
  await expect(page.getByText("list sessions", { exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Previous", exact: true }).click();
  await expect(
    page.getByText("start process", { exact: true }).first(),
  ).toBeVisible();
  await page.getByRole("button", { name: "My devices" }).click();
  await page.getByLabel("Rows").selectOption("10");
  await expect(page.locator("article")).toHaveCount(10);
  await expect(page.getByText("Page 1 of 3")).toBeVisible();
  await expect(
    page.getByRole("heading", { name: "Fixture workstation" }),
  ).toBeVisible();
});
it("keeps authenticated mobile layout within viewport and clears account on logout", async ({
  page,
}, testInfo) => {
  await fixture(page);
  await page.setViewportSize({ width: 375, height: 812 });
  await page.goto("/");
  await expect(
    page.getByRole("heading", { name: "Fixture workstation" }),
  ).toBeVisible();
  expect(
    await page.evaluate(
      () => document.documentElement.scrollWidth <= globalThis.innerWidth,
    ),
  ).toBe(true);
  await page
    .locator("article")
    .filter({ hasText: "Fixture workstation" })
    .getByRole("button", { name: "Activity" })
    .click();
  await expect(page.locator("table")).toBeVisible();
  await page.screenshot({
    path: testInfo.outputPath("activity-mobile.jpg"),
    type: "jpeg",
    quality: 65,
  });
  expect(
    await page.evaluate(
      () => document.documentElement.scrollWidth <= globalThis.innerWidth,
    ),
  ).toBe(true);
  const returnedHome = page.waitForEvent("framenavigated", {
    predicate: (frame) => frame === page.mainFrame(),
  });
  await page.getByRole("button", { name: "Sign out" }).click();
  await returnedHome;
  await expect(page.locator("footer")).toBeVisible();
  await expect(
    page.getByRole("heading", { name: "Sign in to Remote Device Commander" }),
  ).toBeVisible();
  await expect(page.locator("article")).toHaveCount(0);
  await expect(page.locator("table")).toHaveCount(0);
  expect(
    await page.evaluate(
      () =>
        document.querySelector("footer")?.getBoundingClientRect().bottom ?? 0,
    ),
  ).toBeGreaterThanOrEqual(800);
});
