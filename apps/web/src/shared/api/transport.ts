export function createSameOriginFetch(
  origin: string,
): (request: Request) => Promise<Response> {
  const expectedOrigin = new URL(origin).origin;
  return async (request) => {
    if (new URL(request.url).origin !== expectedOrigin) {
      throw new Error("API requests must use the same origin");
    }
    return await globalThis.fetch(
      new Request(request, { credentials: "same-origin", redirect: "error" }),
    );
  };
}
