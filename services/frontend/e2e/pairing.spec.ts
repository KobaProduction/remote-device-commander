import { expect, test as it } from "@playwright/test";

const ID = "11111111-2222-4333-8444-555555555555";
const CODE = "A1B2C3D4E5";
const CSRF = "a".repeat(43);
const DEVICE = "99999999-2222-4333-8444-555555555555";
const preview = {
  device_uuid: DEVICE,
  hostname: "fixture-device",
  os: "linux",
  architecture: "x86_64",
  os_version: "",
  cpu_model: "",
  memory_bytes: "0",
  logical_cpus: 1,
  client_version: "0.1.0",
  temporary: true,
};

it("carries a private link across sign-in and confirms only on click", async ({
  page,
}) => {
  let authenticated = false;
  let confirmations = 0;
  await page.route(`**/api/v1/devices/${DEVICE}`, (route) =>
    route.fulfill({ status: 404 }),
  );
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
  await page.route("**/auth/login?**", (route) => {
    const url = new URL(route.request().url());
    expect(url.searchParams.get("pairing")).toBe(ID);
    expect(url.href).not.toContain(CODE);
    authenticated = true;
    return route.fulfill({
      status: 303,
      headers: { location: `/devices?pairing=${ID}` },
    });
  });
  await page.route("**/api/v1/devices?**", (route) =>
    authenticated
      ? route.fulfill({ json: { items: [], total: "0", next_cursor: null } })
      : route.fulfill({ status: 401 }),
  );
  await page.route(`**/api/v1/pairings/${ID}`, (route) => {
    expect(authenticated).toBe(true);
    return route.fulfill({ json: preview });
  });
  await page.route(`**/api/v1/pairings/${ID}/confirm`, (route) => {
    expect(authenticated).toBe(true);
    expect(route.request().headers()["x-rdc-csrf"]).toBe(CSRF);
    expect(route.request().url()).not.toContain(CODE);
    expect(route.request().postDataJSON()).toEqual({ verification_code: CODE });
    confirmations += 1;
    return route.fulfill({ status: 204 });
  });
  await page.goto(`/devices?pairing=${ID}#confirm=${CODE}`);
  const signIn = page.getByRole("button", { name: "Sign in", exact: true });
  await expect(signIn).toBeVisible();
  expect(new URL(page.url()).hash).toBe("");
  expect(confirmations).toBe(0);
  await signIn.click();
  const confirm = page.getByRole("button", { name: "Confirm device" });
  await expect(confirm).toBeEnabled();
  await expect(page.getByText("fixture-device", { exact: true })).toBeVisible();
  await expect(page.locator("#pairing-code")).toHaveCount(0);
  expect(
    await page.evaluate(() => sessionStorage.getItem("rdc.pairing-handoff")),
  ).toBeNull();
  expect(confirmations).toBe(0);
  await confirm.click();
  await expect.poll(() => confirmations).toBe(1);
  await expect(page.locator("body")).not.toContainText(CODE);
  await expect(page).toHaveURL("/devices");
  await expect(page.getByText("Register this device")).toHaveCount(0);
  await page.reload();
  await expect(
    page.getByText("Add device", { exact: true }).first(),
  ).toBeVisible();
  expect(confirmations).toBe(1);
});

it("clears an expired pairing link and keeps it cleared on reload", async ({
  page,
}) => {
  let previews = 0;
  await page.route("**/auth/me", (route) =>
    route.fulfill({
      json: {
        issuer: "https://fixture.invalid",
        subject: "fixture",
        display_name: "Test account",
        csrf_token: CSRF,
      },
    }),
  );
  await page.route("**/api/v1/devices?**", (route) =>
    route.fulfill({ json: { items: [], total: "0", next_cursor: null } }),
  );
  await page.route(`**/api/v1/pairings/${ID}`, (route) => {
    previews++;
    return route.fulfill({ status: 404 });
  });
  await page.goto(`/devices?pairing=${ID}#confirm=${CODE}`);
  await expect(page).toHaveURL("/devices");
  await expect(page.getByText("Register this device")).toHaveCount(0);
  const dismiss = page.getByRole("button", { name: "Dismiss" });
  await dismiss.click();
  await expect(dismiss).toHaveCount(0);
  await page.reload();
  await expect(page.getByText("No devices available")).toBeVisible();
  expect(previews).toBe(1);
});

it("cleans up cancellation and expiry during confirmation", async ({
  page,
}) => {
  await page.route("**/auth/me", (route) =>
    route.fulfill({
      json: {
        issuer: "https://fixture.invalid",
        subject: "fixture",
        display_name: "Test account",
        csrf_token: CSRF,
      },
    }),
  );
  await page.route("**/api/v1/devices?**", (route) =>
    route.fulfill({ json: { items: [], total: "0", next_cursor: null } }),
  );
  await page.route(`**/api/v1/pairings/${ID}`, (route) =>
    route.fulfill({ json: preview }),
  );
  await page.route(`**/api/v1/pairings/${ID}/confirm`, (route) =>
    route.fulfill({ status: 404 }),
  );
  const url = `/devices?pairing=${ID}#confirm=${CODE}`;
  await page.goto(url);
  await page.getByRole("button", { name: "Cancel" }).click();
  await expect(page).toHaveURL("/devices");
  await expect(page.getByRole("button", { name: "Dismiss" })).toHaveCount(0);
  await page.goto(url);
  await page.getByRole("button", { name: "Confirm device" }).click();
  await expect(page).toHaveURL("/devices");
  await expect(page.getByText("Register this device")).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Dismiss" })).toBeVisible();
});
