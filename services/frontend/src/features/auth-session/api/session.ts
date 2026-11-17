export type SessionResult =
  | { kind: "authenticated"; displayName: string | null; csrfToken: string }
  | { kind: "unauthenticated" | "unconfigured" | "unavailable" };

const csrfPattern = /^[A-Za-z0-9_-]{43}$/u;

function verifiedSession(value: unknown): SessionResult {
  if (typeof value !== "object" || value === null) {
    return { kind: "unavailable" };
  }
  if (
    !("issuer" in value) ||
    typeof value.issuer !== "string" ||
    !value.issuer.startsWith("https://")
  ) {
    return { kind: "unavailable" };
  }
  if (
    !("subject" in value) ||
    typeof value.subject !== "string" ||
    !value.subject ||
    value.subject.length > 255
  ) {
    return { kind: "unavailable" };
  }
  if (
    !("csrf_token" in value) ||
    typeof value.csrf_token !== "string" ||
    !csrfPattern.test(value.csrf_token)
  ) {
    return { kind: "unavailable" };
  }
  if (
    !("display_name" in value) ||
    (value.display_name !== null &&
      (typeof value.display_name !== "string" ||
        value.display_name.length > 256))
  ) {
    return { kind: "unavailable" };
  }
  return {
    kind: "authenticated",
    displayName: value.display_name,
    csrfToken: value.csrf_token,
  };
}

export async function readBrowserSession(
  fetcher: typeof globalThis.fetch = globalThis.fetch,
): Promise<SessionResult> {
  try {
    const response = await fetcher("/auth/me", {
      credentials: "same-origin",
      cache: "no-store",
      redirect: "error",
    });
    if (response.status === 401) {
      return { kind: "unauthenticated" };
    }
    if (response.status === 404) {
      return { kind: "unconfigured" };
    }
    if (!response.ok) {
      return { kind: "unavailable" };
    }
    const value: unknown = await response.json();
    return verifiedSession(value);
  } catch {
    return { kind: "unavailable" };
  }
}

export async function endBrowserSession(
  csrfToken: string,
  fetcher: typeof globalThis.fetch = globalThis.fetch,
): Promise<boolean> {
  if (!csrfPattern.test(csrfToken)) {
    return false;
  }
  try {
    const response = await fetcher("/auth/logout", {
      method: "POST",
      credentials: "same-origin",
      cache: "no-store",
      redirect: "error",
      headers: { "x-rdc-csrf": csrfToken },
    });
    return response.status === 204;
  } catch {
    return false;
  }
}
