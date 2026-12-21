import { flushPromises, mount } from "@vue/test-utils";
import { afterEach, expect, it, vi } from "vitest";
import AgentGuidance from "./AgentGuidance.vue";

afterEach(() => {
  vi.unstubAllGlobals();
});

const profile = {
  guide: "Open the client guide",
  instructions: "Call read_skill_first",
  tools: ["list_devices"],
  user: { revision: 3, entries: [] },
};

it("keeps the developer guide read-only and submits only the signed-in user's preferences", async () => {
  const fetch = vi
    .fn()
    .mockResolvedValueOnce(Response.json(profile))
    .mockResolvedValueOnce(new Response(null, { status: 409 }));
  vi.stubGlobal("fetch", fetch);
  const panel = mount(AgentGuidance, { props: { csrfToken: "fixture" } });
  await flushPromises();
  expect(panel.text()).toContain(profile.instructions);
  expect(panel.get('a[href$="/docs/installation.md"]').text()).toContain(
    "Install or remove",
  );
  await panel.get("button[data-add]").trigger("click");
  await panel.get("textarea").setValue("Prefer portable mode");
  await panel.get("form").trigger("submit");
  await flushPromises();
  const request: Request = fetch.mock.calls[1]?.[0];
  expect(request.method).toBe("PUT");
  expect(request.headers.get("x-rdc-csrf")).toBe("fixture");
  expect(await request.json()).toEqual({
    revision: 3,
    entries: [{ enabled: true, text: "Prefer portable mode", tool: "" }],
  });
  expect(panel.text()).toContain("another session");
  panel.unmount();
});
