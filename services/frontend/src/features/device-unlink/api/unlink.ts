import { createManagementClient } from "@/shared/api/index.ts";

export async function unlinkDevice(
  deviceId: string,
  csrfToken: string,
): Promise<boolean> {
  try {
    const client = createManagementClient(globalThis.location.origin);
    const result = await client.DELETE("/api/v1/devices/{device_uuid}", {
      params: {
        path: { device_uuid: deviceId },
        header: { "x-rdc-csrf": csrfToken },
      },
    });
    return result.response.status === 204;
  } catch {
    return false;
  }
}

export async function unlinkAllDevices(csrfToken: string): Promise<boolean> {
  try {
    const client = createManagementClient(globalThis.location.origin);
    const result = await client.DELETE("/api/v1/devices", {
      params: { header: { "x-rdc-csrf": csrfToken } },
    });
    return result.response.status === 204;
  } catch {
    return false;
  }
}
