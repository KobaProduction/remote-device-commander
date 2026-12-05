import { flushPromises, mount } from "@vue/test-utils";
import { afterEach, describe, expect, it, vi } from "vitest";
import PairingPanel from "./PairingPanel.vue";

const pairingId = "11111111-2222-4333-8444-555555555555";
const linkCode = "A1B2C3D4E5";
const preview = {
  device_uuid: "99999999-2222-4333-8444-555555555555",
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

describe("pairing confirmation", () => {
  afterEach(() => vi.unstubAllGlobals());

  it("uses one explicit click and sends the secret only in the authenticated POST body", async () => {
    const requests: Request[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn((input: Request) => {
        requests.push(input);
        return input.method === "GET"
          ? new Response(JSON.stringify(preview), {
              headers: { "Content-Type": "application/json" },
            })
          : new Response(null, { status: 204 });
      }),
    );
    const panel = mount(PairingPanel, {
      props: { pairingId, linkCode, csrfToken: "fixture-csrf" },
    });
    await flushPromises();
    expect(requests).toHaveLength(1);
    expect(panel.text()).toContain("fixture-device");
    expect(panel.find("#pairing-code").exists()).toBe(false);
    expect(panel.text()).not.toContain(linkCode);
    expect(
      panel.get('button[type="submit"]').attributes("disabled"),
    ).toBeUndefined();
    await panel.get("form").trigger("submit");
    await flushPromises();
    expect(requests).toHaveLength(2);
    const post = requests[1];
    expect(post?.method).toBe("POST");
    expect(post?.url).not.toContain(linkCode);
    expect(post?.headers.get("x-rdc-csrf")).toBe("fixture-csrf");
    expect(await post?.json()).toEqual({ verification_code: linkCode });
    expect(panel.emitted("approved")).toEqual([[preview.device_uuid]]);
    panel.unmount();
  });

  it("retains the manual form for a legacy client without the fragment", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(
        async () =>
          new Response(JSON.stringify(preview), {
            headers: { "Content-Type": "application/json" },
          }),
      ),
    );
    const panel = mount(PairingPanel, {
      props: { pairingId, csrfToken: "fixture-csrf" },
    });
    await flushPromises();
    expect(panel.find("#pairing-code").exists()).toBe(true);
    expect(
      panel.get('button[type="submit"]').attributes("disabled"),
    ).toBeDefined();
    panel.unmount();
  });
});
