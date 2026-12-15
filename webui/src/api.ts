export type ApprovalMode = "auto_approve" | "shell_and_overwrite" | "all_mutations";
export type ShellRuleEffect = "allow" | "deny" | "ask";
export type ShellIsolationMode = "none" | "landlock" | "bwrap";
export type ApprovalAction =
  | "write_file"
  | "edit_file"
  | "apply_patch"
  | "delete_file"
  | "move_file"
  | "run_command"
  | "kill_command"
  | "git_mutate";
export type ResolutionKind = "approve_once" | "approve_session" | "deny";
export type TunnelStateKind = "stopped" | "starting" | "running" | "error";
export type UpdateStateKind =
  | "idle"
  | "checking"
  | "update_available"
  | "up_to_date"
  | "downloading"
  | "installed_restart_required"
  | "error";

export interface StatusResponse {
  version: string;
  auth_enabled: boolean;
  user: string;
  pending_approvals: number;
  running_tasks: number;
  read_only: boolean;
  tunnel_state: TunnelStateKind;
  config_path: string | null;
  storage_path: string | null;
}

export interface ShellRule {
  effect: ShellRuleEffect;
  program: string;
  args_regex: string | null;
}

export interface SandboxConfig {
  deny_globs: string[];
  allow_globs: string[];
}

export interface StorageConfig {
  enabled: boolean;
  path: string | null;
  rollback_capacity: number;
}

export interface ApprovalConfig {
  mode: ApprovalMode;
  read_only: boolean;
  timeout_secs: number;
  shell_allow_prefixes: string[];
  shell_deny_prefixes: string[];
  shell_rules: ShellRule[];
  allow_shell_metachars_auto_approve: boolean;
}

export interface ShellConfig {
  default_wait_secs: number;
  max_wait_secs: number;
  default_max_output_bytes: number;
  max_tasks: number;
  max_runtime_secs: number;
  completed_task_ttl_secs: number;
  scrub_env_prefixes: string[];
  isolation: ShellIsolationMode;
  isolation_fail_closed: boolean;
  sandbox_ro_paths: string[];
  sandbox_rw_paths: string[];
  bwrap_bin: string;
  bwrap_unshare_net: boolean;
}

export interface TunnelConfig {
  enabled: boolean;
  token: string | null;
  cloudflared_bin: string;
  extra_args: string[];
}

export interface TunnelConfigUpdate {
  enabled: boolean;
  cloudflared_bin: string;
  extra_args: string[];
  token?: string;
  clear_token?: boolean;
}

export interface TunnelStatusSnapshot {
  state: TunnelStateKind;
  pid: number | null;
  cloudflared_bin: string;
  has_token: boolean;
  enabled: boolean;
  last_error: string | null;
  recent_logs: string[];
}

export interface UpdateConfig {
  manifest_url: string;
  allowed_url_prefixes: string[];
  pins_file: string | null;
  epoch_file: string | null;
  max_archive_bytes: number;
}

export interface UpdateStatusSnapshot {
  current_version: string;
  state: UpdateStateKind;
  available_version: string | null;
  asset_url: string | null;
  asset_size: number | null;
  downloaded_bytes: number;
  total_bytes: number | null;
  manifest_url: string;
  pins_configured: boolean;
  last_checked_at: string | null;
  last_error: string | null;
}

export interface AppConfig {
  bind_addr: string;
  allow_non_loopback: boolean;
  workspaces: string[];
  allowed_hosts: string[];
  stateless_mcp: boolean;
  tunnel: TunnelConfig;
  approval: ApprovalConfig;
  sandbox: SandboxConfig;
  shell: ShellConfig;
  update: UpdateConfig;
  storage: StorageConfig;
  audit_capacity: number;
}

export interface ConfigResponse {
  config: AppConfig;
  tunnel_token_configured: boolean;
  config_path: string | null;
}

export interface ConfigUpdate {
  workspaces: string[];
  allowed_hosts: string[];
  approval: ApprovalConfig;
  sandbox?: SandboxConfig;
  shell: ShellConfig;
  tunnel?: TunnelConfigUpdate;
  update?: UpdateConfig;
}

export interface ConfigUpdateResponse {
  config: AppConfig;
  tunnel_token_configured: boolean;
  persisted: boolean;
  message: string;
}

export interface PendingApprovalView {
  id: string;
  created_at: string;
  expires_at: string;
  suggested_rule: string | null;
  request: {
    actor: string;
    action: ApprovalAction;
    summary: string;
    details: Record<string, unknown>;
  };
}

export interface SessionRule {
  kind: "action" | "command_prefix";
  value: string;
}

export interface ApprovalsResponse {
  pending: PendingApprovalView[];
  session_rules: SessionRule[];
}

export interface TaskSnapshot {
  task_id: string;
  command: string;
  status: "running" | "completed" | "killed" | "timed_out" | "failed_to_spawn";
  exit_code: number | null;
  stdout: string;
  stderr: string;
  truncated: boolean;
  dropped_bytes: number;
}

export interface AuditEntry {
  timestamp: string;
  actor: string;
  tool: string;
  summary: string;
  outcome: string;
  duration_ms: number;
  rollback_id?: string;
  rolled_back: boolean;
}

export interface RollbackResult {
  id: string;
  tool: string;
  restored: string[];
  removed: string[];
}

export interface LogEntry {
  timestamp: string;
  level: string;
  target: string;
  message: string;
}

async function requestJson<T>(url: string, init?: RequestInit): Promise<T> {
  const resp = await fetch(url, {
    headers: { "Content-Type": "application/json", ...(init?.headers ?? {}) },
    ...init,
  });
  const text = await resp.text();
  const data = text ? JSON.parse(text) : {};
  if (!resp.ok) {
    throw new Error(data.error ?? `HTTP ${resp.status}`);
  }
  return data as T;
}

export const api = {
  getStatus: () => requestJson<StatusResponse>("/api/status"),
  getConfig: () => requestJson<ConfigResponse>("/api/config"),
  updateConfig: (body: ConfigUpdate) =>
    requestJson<ConfigUpdateResponse>("/api/config", {
      method: "PUT",
      body: JSON.stringify(body),
    }),
  getApprovals: () => requestJson<ApprovalsResponse>("/api/approvals"),
  resolveApproval: (
    id: string,
    payload: { decision: ResolutionKind; reason?: string; session_rule?: string },
  ) =>
    requestJson<{ ok: boolean }>(`/api/approvals/${encodeURIComponent(id)}/resolve`, {
      method: "POST",
      body: JSON.stringify(payload),
    }),
  removeSessionRule: (idx: number) =>
    requestJson<{ ok: boolean }>(`/api/approvals/session-rules/${idx}`, {
      method: "DELETE",
    }),
  clearSessionRules: () =>
    requestJson<{ ok: boolean }>("/api/approvals/session-rules", {
      method: "DELETE",
    }),
  getTasks: () => requestJson<{ tasks: TaskSnapshot[] }>("/api/tasks"),
  killTask: (id: string) =>
    requestJson<{ task: TaskSnapshot }>(`/api/tasks/${encodeURIComponent(id)}/kill`, {
      method: "POST",
    }),
  getTunnel: () => requestJson<TunnelStatusSnapshot>("/api/tunnel"),
  startTunnel: () =>
    requestJson<TunnelStatusSnapshot>("/api/tunnel/start", { method: "POST" }),
  stopTunnel: () =>
    requestJson<TunnelStatusSnapshot>("/api/tunnel/stop", { method: "POST" }),
  restartTunnel: () =>
    requestJson<TunnelStatusSnapshot>("/api/tunnel/restart", { method: "POST" }),
  getAudit: (
    limit = 100,
    filters?: { tool?: string; actor?: string; outcome?: string },
  ) => {
    const params = new URLSearchParams({ limit: String(limit) });
    if (filters?.tool) params.set("tool", filters.tool);
    if (filters?.actor) params.set("actor", filters.actor);
    if (filters?.outcome) params.set("outcome", filters.outcome);
    return requestJson<{ entries: AuditEntry[] }>(`/api/audit?${params.toString()}`);
  },
  rollbackAudit: (rollbackId: string) =>
    requestJson<RollbackResult>(`/api/audit/${encodeURIComponent(rollbackId)}/rollback`, {
      method: "POST",
    }),
  getLogs: (limit = 200, level = "ALL") =>
    requestJson<{ entries: LogEntry[] }>(
      `/api/logs?limit=${limit}&level=${encodeURIComponent(level)}`,
    ),
  getUpdate: () => requestJson<UpdateStatusSnapshot>("/api/update"),
  checkUpdate: () =>
    requestJson<UpdateStatusSnapshot>("/api/update/check", { method: "POST" }),
  applyUpdate: () =>
    requestJson<UpdateStatusSnapshot>("/api/update/apply", { method: "POST" }),
};
