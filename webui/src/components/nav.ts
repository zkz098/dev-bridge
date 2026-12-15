import type { MessageKey } from "../i18n";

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
  labelKey: MessageKey;
  icon: string;
}

export const NAV_ITEMS: NavItem[] = [
  { key: "approvals", labelKey: "nav.approvals", icon: "i-ri-shield-check-line" },
  { key: "config", labelKey: "nav.config", icon: "i-ri-settings-3-line" },
  { key: "tunnel", labelKey: "nav.tunnel", icon: "i-ri-global-line" },
  { key: "tasks", labelKey: "nav.tasks", icon: "i-ri-terminal-box-line" },
  { key: "audit", labelKey: "nav.audit", icon: "i-ri-history-line" },
  { key: "logs", labelKey: "nav.logs", icon: "i-ri-file-list-3-line" },
  { key: "update", labelKey: "nav.update", icon: "i-ri-refresh-line" },
];
