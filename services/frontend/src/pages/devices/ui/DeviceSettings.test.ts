import { flushPromises, mount } from "@vue/test-utils";
import { afterEach, expect, it, vi } from "vitest";
import DeviceSettings from "./DeviceSettings.vue";

const props = {
  deviceId: "00000000-0000-4000-8000-000000000001",
  label: "Workstation",
  csrfToken: "fixture",
  controlEnabled: true,
};

afterEach(() => vi.unstubAllGlobals());

it("saves name and terminal slots through the real management API contracts", async () => {
  const requests: Request[] = [];
  vi.stubGlobal(
    "fetch",
    vi.fn((request: Request) => {
      requests.push(request);
      if (request.method === "GET") {
        return Response.json({ terminal_limit: 4 });
      }
      return new Response(null, { status: 204 });
    }),
  );
  const settings = mount(DeviceSettings, { props });
  await flushPromises();
  await settings.get("input").setValue("Office");
  await settings.get("select").setValue("6");
  await settings.get("form").trigger("submit");
  await flushPromises();
  const updates = requests.filter((request) => request.method === "PUT");
  expect(updates).toHaveLength(2);
  expect(updates.map((request) => request.url)).toEqual([
    expect.stringContaining("/alias"),
    expect.stringContaining("/terminal-limit"),
  ]);
  expect(
    updates.every(
      (request) => request.headers.get("x-rdc-csrf") === props.csrfToken,
    ),
  ).toBe(true);
  expect(await updates[0]?.json()).toEqual({ alias: "Office" });
  expect(await updates[1]?.json()).toEqual({ terminal_limit: 6 });
  expect(settings.emitted("renamed")).toEqual([["Office"]]);
  expect(
    settings.get("button[type=submit]").attributes("disabled"),
  ).toBeDefined();
});

it("preserves a successful rename when terminal update fails and retries only the limit", async () => {
  const updates: string[] = [];
  let limitFailures = 1;
  vi.stubGlobal(
    "fetch",
    vi.fn((request: Request) => {
      if (request.method === "GET") {
        return Response.json({ terminal_limit: 4 });
      }
      updates.push(request.url);
      if (request.url.endsWith("/terminal-limit") && limitFailures-- > 0) {
        return new Response(null, { status: 503 });
      }
      return new Response(null, { status: 204 });
    }),
  );
  const settings = mount(DeviceSettings, { props });
  await flushPromises();
  await settings.get("input").setValue("Office");
  await settings.get("select").setValue("6");
  await settings.get("form").trigger("submit");
  await flushPromises();
  expect(settings.get('[role="alert"]').text()).toContain(
    "Unable to save terminal slots",
  );
  await settings.get("form").trigger("submit");
  await flushPromises();
  expect(updates.filter((url) => url.endsWith("/alias"))).toHaveLength(1);
  expect(updates.filter((url) => url.endsWith("/terminal-limit"))).toHaveLength(
    2,
  );
});

it("hides terminal settings when control is disabled", () => {
  vi.stubGlobal("fetch", vi.fn());
  const settings = mount(DeviceSettings, {
    props: { ...props, controlEnabled: false },
  });
  expect(settings.find("select").exists()).toBe(false);
  expect(settings.text()).toContain("Enable control");
});
