export type TabKey =
  | "approvals"
  | "config"
  | "tunnel"
  | "tasks"
  | "audit"
  | "logs"
  | "update";

export interface NavItem {
  key: TabKey;
  label: string;
  icon: string;
}

export const NAV_ITEMS: NavItem[] = [
  { key: "approvals", label: "Approvals", icon: "i-ri-shield-check-line" },
  { key: "config", label: "Config", icon: "i-ri-settings-3-line" },
  { key: "tunnel", label: "Tunnel", icon: "i-ri-global-line" },
  { key: "tasks", label: "Tasks", icon: "i-ri-terminal-box-line" },
  { key: "audit", label: "Audit", icon: "i-ri-history-line" },
  { key: "logs", label: "Logs", icon: "i-ri-file-list-3-line" },
  { key: "update", label: "Update", icon: "i-ri-refresh-line" },
];
