export type Device = {
  id: string;
  label: string;
  platform: string;
  approval: "pending" | "approved" | "rejected" | "revoked";
  online: boolean;
  lastSeen: string | null;
  generation: string | null;
  capabilities: { terminal: boolean; files: boolean; proxy: boolean };
};
