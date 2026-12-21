import { flushPromises, mount } from "@vue/test-utils";
import { afterEach, expect, it, vi } from "vitest";
import DeviceControl from "./DeviceControl.vue";

const props = {
  deviceId: "00000000-0000-4000-8000-000000000001",
  label: "Workstation",
  csrfToken: "fixture",
  enabled: true,
};

afterEach(() => {
  vi.unstubAllGlobals();
});

it.each([true, false])("changes control from %s with CSRF", async (enabled) => {
  const fetch = vi.fn(
    async (_request: Request) => new Response(null, { status: 204 }),
  );
  vi.stubGlobal("fetch", fetch);
  const control = mount(DeviceControl, { props: { ...props, enabled } });
  expect(control.text()).toContain(enabled ? "Disable" : "Enable");
  await control.get("button").trigger("click");
  await flushPromises();
  const request = fetch.mock.calls[0]?.[0];
  expect(request?.method).toBe("PUT");
  expect(request?.url).toContain(`/devices/${props.deviceId}/control`);
  expect(request?.headers.get("x-rdc-csrf")).toBe(props.csrfToken);
  expect(await request?.json()).toEqual({ enabled: !enabled });
  expect(control.emitted("changed")).toEqual([[!enabled]]);
});

it("reports a denied update without claiming success", async () => {
  vi.stubGlobal("fetch", async () => new Response(null, { status: 403 }));
  const control = mount(DeviceControl, { props });
  await control.get("button").trigger("click");
  await flushPromises();
  expect(control.get('[role="alert"]').text()).toContain("Refresh");
  expect(control.emitted("changed")).toBeUndefined();
});
