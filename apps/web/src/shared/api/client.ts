import createClient, { type Client } from "openapi-fetch";
import type { paths } from "./generated/schema.d.ts";
import { createSameOriginFetch } from "./transport.ts";

export function createManagementClient(origin: string): Client<paths> {
  return createClient<paths>({
    baseUrl: origin,
    fetch: createSameOriginFetch(origin),
  });
}
