const authorizationEvents = new EventTarget();
let authorizationEpoch = 0;

/** Advances the request boundary whenever the browser identity changes. */
export function advanceAuthorizationEpoch(): void {
  authorizationEpoch += 1;
}

/** One event source for all protected management requests. */
export function onUnauthorized(listener: EventListener): () => void {
  authorizationEvents.addEventListener("unauthorized", listener);
  return () =>
    authorizationEvents.removeEventListener("unauthorized", listener);
}

export function createSameOriginFetch(
  origin: string,
): (request: Request) => Promise<Response> {
  const expectedOrigin = new URL(origin).origin;
  return async (request) => {
    if (new URL(request.url).origin !== expectedOrigin) {
      throw new Error("API requests must use the same origin");
    }
    const requestEpoch = authorizationEpoch;
    const response = await globalThis.fetch(
      new Request(request, { credentials: "same-origin", redirect: "error" }),
    );
    if (
      response.status === 401 &&
      !request.signal.aborted &&
      requestEpoch === authorizationEpoch
    ) {
      authorizationEvents.dispatchEvent(new Event("unauthorized"));
    }
    return response;
  };
}
