// A tab-local, expiring handoff across the existing OIDC navigation.
// The fragment is stripped before login; the code never enters an HTTP URL.
const key = "rdc.pairing-handoff";
const lifetime = 10 * 60 * 1000;
const fragmentPattern = /^#confirm=([A-Fa-f0-9]{10})$/u;
const codePattern = /^[A-Fa-f0-9]{10}$/u;

interface Handoff {
  id: string;
  code: string;
  expires: number;
}

export function clearPairingLink(): void {
  try {
    globalThis.sessionStorage.removeItem(key);
  } catch {
    // Storage can be disabled. Never fall back to persistent localStorage.
  }
}

function restore(id: string): string | null {
  try {
    const raw = globalThis.sessionStorage.getItem(key);
    if (!raw) {
      return null;
    }
    const value: unknown = JSON.parse(raw);
    if (
      typeof value === "object" &&
      value !== null &&
      "id" in value &&
      value.id === id &&
      "code" in value &&
      typeof value.code === "string" &&
      codePattern.test(value.code) &&
      "expires" in value &&
      typeof value.expires === "number" &&
      value.expires > Date.now() &&
      value.expires <= Date.now() + lifetime
    ) {
      return value.code;
    }
  } catch {
    // An invalid or inaccessible handoff cannot authorize confirmation.
  }
  clearPairingLink();
  return null;
}

function store(handoff: Handoff): void {
  try {
    globalThis.sessionStorage.setItem(key, JSON.stringify(handoff));
  } catch {
    // An already signed-in browser can still use the in-memory code.
  }
}

export function capturePairingLink(id: string | null): string | null {
  const fragment = globalThis.location.hash;
  if (fragment.startsWith("#confirm=")) {
    globalThis.history.replaceState(
      globalThis.history.state,
      "",
      globalThis.location.pathname + globalThis.location.search,
    );
    clearPairingLink();
    const code = fragmentPattern.exec(fragment)?.[1];
    if (id && code) {
      store({ id, code, expires: Date.now() + lifetime });
      return code;
    }
    return null;
  }
  if (!id) {
    clearPairingLink();
    return null;
  }
  return restore(id);
}
