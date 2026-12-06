import { type components, createManagementClient } from "@/shared/api/index.ts";

export type PairingPreview = components["schemas"]["PairingPreview"];
type Result =
  | { kind: "ready"; preview: PairingPreview }
  | { kind: "missing" | "unauthorized" | "unavailable" };
export type Confirmation =
  | "approved"
  | "invalid-code"
  | "missing"
  | "conflict"
  | "unauthorized"
  | "unavailable";

const uuidPattern =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/iu;

export function pairingLocator(value: unknown): string | null {
  return typeof value === "string" && uuidPattern.test(value) ? value : null;
}

export async function fetchPairing(id: string): Promise<Result> {
  try {
    const client = createManagementClient(globalThis.location.origin);
    const result = await client.GET("/api/v1/pairings/{pairing_uuid}", {
      params: { path: { pairing_uuid: id } },
      cache: "no-store",
    });
    if (result.response.status === 401) {
      return { kind: "unauthorized" };
    }
    if (result.response.status === 404) {
      return { kind: "missing" };
    }
    if (!(result.response.ok && result.data)) {
      return { kind: "unavailable" };
    }
    return { kind: "ready", preview: result.data };
  } catch {
    return { kind: "unavailable" };
  }
}

export async function lookupPairing(
  code: string,
  csrf: string,
): Promise<
  | { kind: "located"; id: string }
  | {
      kind:
        | "missing"
        | "limited"
        | "invalid-code"
        | "unauthorized"
        | "unavailable";
    }
> {
  try {
    const client = createManagementClient(globalThis.location.origin);
    const result = await client.POST("/api/v1/pairings/lookup", {
      params: { header: { "x-rdc-csrf": csrf } },
      body: { verification_code: code.trim().toUpperCase() },
      cache: "no-store",
    });
    switch (result.response.status) {
      case 400:
        return { kind: "invalid-code" };
      case 401:
      case 403:
        return { kind: "unauthorized" };
      case 404:
        return { kind: "missing" };
      case 429:
        return { kind: "limited" };
      default: {
        const id = pairingLocator(result.data?.pairing_uuid);
        return result.response.ok && id
          ? { kind: "located", id }
          : { kind: "unavailable" };
      }
    }
  } catch {
    return { kind: "unavailable" };
  }
}

function confirmationStatus(status: number): Confirmation {
  switch (status) {
    case 204:
      return "approved";
    case 400:
      return "invalid-code";
    case 401:
    case 403:
      return "unauthorized";
    case 404:
      return "missing";
    case 409:
      return "conflict";
    default:
      return "unavailable";
  }
}

export async function confirmPairing(
  id: string,
  code: string,
  csrf: string,
): Promise<Confirmation> {
  try {
    const client = createManagementClient(globalThis.location.origin);
    const result = await client.POST(
      "/api/v1/pairings/{pairing_uuid}/confirm",
      {
        params: { path: { pairing_uuid: id }, header: { "x-rdc-csrf": csrf } },
        body: { verification_code: code.trim().toUpperCase() },
        cache: "no-store",
      },
    );
    return confirmationStatus(result.response.status);
  } catch {
    return "unavailable";
  }
}
