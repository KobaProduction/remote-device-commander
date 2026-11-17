import { describe, expect, it, vi } from "vitest";
import { endBrowserSession, readBrowserSession } from "./session.ts";

function respond(value: unknown, status = 200): Response {
  return new Response(JSON.stringify(value), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

const valid = {
  issuer: "https://identity.example",
  subject: "subject-123",
  display_name: "Operator",
  csrf_token: "C".repeat(43),
};

describe("same-origin browser session boundary", () => {
  it("distinguishes an authenticated account from no session and disabled OIDC", async () => {
    const ok = vi.fn().mockResolvedValue(respond(valid));
    expect(await readBrowserSession(ok)).toEqual({
      kind: "authenticated",
      displayName: "Operator",
      csrfToken: valid.csrf_token,
    });
    expect(ok).toHaveBeenCalledWith("/auth/me", {
      credentials: "same-origin",
      cache: "no-store",
      redirect: "error",
    });
    expect(
      await readBrowserSession(vi.fn().mockResolvedValue(respond(null, 401))),
    ).toEqual({ kind: "unauthenticated" });
    expect(
      await readBrowserSession(vi.fn().mockResolvedValue(respond(null, 404))),
    ).toEqual({ kind: "unconfigured" });
  });

  it("rejects forged session shapes without saving credentials", async () => {
    const fetcher = vi
      .fn()
      .mockResolvedValue(respond({ ...valid, csrf_token: "wrong" }));
    expect(await readBrowserSession(fetcher)).toEqual({ kind: "unavailable" });
    expect(
      await readBrowserSession(vi.fn().mockRejectedValue(new Error("offline"))),
    ).toEqual({ kind: "unavailable" });
  });

  it("POST logout only with session-bound CSRF and same-origin cookies", async () => {
    const fetcher = vi
      .fn()
      .mockResolvedValue(new Response(null, { status: 204 }));
    expect(await endBrowserSession(valid.csrf_token, fetcher)).toBe(true);
    expect(fetcher).toHaveBeenCalledWith("/auth/logout", {
      method: "POST",
      credentials: "same-origin",
      cache: "no-store",
      redirect: "error",
      headers: { "x-rdc-csrf": valid.csrf_token },
    });
    fetcher.mockClear();
    expect(await endBrowserSession("invalid", fetcher)).toBe(false);
    expect(fetcher).not.toHaveBeenCalled();
  });
});
