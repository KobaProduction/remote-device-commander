import { afterEach, describe, expect, it } from "vitest";
import { capturePairingLink, clearPairingLink } from "./link.ts";

const id = "11111111-2222-4333-8444-555555555555";
const other = "22222222-2222-4333-8444-555555555555";
const code = "A1B2C3D4E5";

describe("single-link browser handoff", () => {
  afterEach(() => {
    clearPairingLink();
    globalThis.history.replaceState(null, "", "/devices");
  });

  it("captures the secret from the fragment and removes it from navigation", () => {
    globalThis.history.replaceState(
      null,
      "",
      `/devices?pairing=${id}#confirm=${code}`,
    );
    expect(capturePairingLink(id)).toBe(code);
    expect(globalThis.location.hash).toBe("");
    expect(globalThis.location.search).toBe(`?pairing=${id}`);
    expect(capturePairingLink(id)).toBe(code);
  });

  it("never restores another transaction or a consumed code", () => {
    globalThis.history.replaceState(
      null,
      "",
      `/devices?pairing=${id}#confirm=${code}`,
    );
    expect(capturePairingLink(id)).toBe(code);
    expect(capturePairingLink(other)).toBeNull();
    expect(capturePairingLink(id)).toBeNull();
    globalThis.history.replaceState(
      null,
      "",
      `/devices?pairing=${id}#confirm=${code}`,
    );
    expect(capturePairingLink(id)).toBe(code);
    clearPairingLink();
    expect(capturePairingLink(id)).toBeNull();
  });

  it("rejects malformed or ambiguous fragments", () => {
    for (const fragment of [
      "#confirm=bad",
      `#confirm=${code}&confirm=${code}`,
      "#confirm=FFFFFFFFFFF",
    ]) {
      globalThis.history.replaceState(
        null,
        "",
        `/devices?pairing=${id}${fragment}`,
      );
      expect(capturePairingLink(id)).toBeNull();
      expect(globalThis.location.hash).toBe("");
    }
  });
});
