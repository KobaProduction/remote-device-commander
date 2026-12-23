export type Device = {
  id: string;
  label: string;
  clientVersion?: string | null;
  releaseChannel?: string | null;
  platform: string;
  approval: "pending" | "approved" | "suspended" | "rejected" | "revoked";
  online: boolean;
  controlEnabled: boolean;
  lastSeen: string | null;
  generation: string | null;
  capabilities: { terminal: boolean; files: boolean; proxy: boolean };
};
