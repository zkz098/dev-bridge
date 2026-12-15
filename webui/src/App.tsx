import { Show, createSignal, onCleanup, onMount } from "solid-js";
import {
  api,
  type AppConfig,
  type AuditEntry,
  type LogEntry,
  type PendingApprovalView,
  type SessionRule,
  type StatusResponse,
  type TaskSnapshot,
  type TunnelStatusSnapshot,
  type UpdateStatusSnapshot,
} from "./api";
import { ApprovalsTab } from "./components/ApprovalsTab";
import { AuditTab } from "./components/AuditTab";
import { ConfigTab } from "./components/ConfigTab";
import { LogsTab } from "./components/LogsTab";
import { TasksTab } from "./components/TasksTab";
import { TunnelTab } from "./components/TunnelTab";
import { UpdateTab } from "./components/UpdateTab";

type TabKey = "approvals" | "config" | "tunnel" | "tasks" | "audit" | "logs" | "update";

export function App() {
  const [tab, setTab] = createSignal<TabKey>("approvals");
  const [status, setStatus] = createSignal<StatusResponse | null>(null);
  const [config, setConfig] = createSignal<AppConfig | null>(null);
  const [tokenConfigured, setTokenConfigured] = createSignal(false);
  const [configPath, setConfigPath] = createSignal<string | null>(null);
  const [pending, setPending] = createSignal<PendingApprovalView[]>([]);
  const [sessionRules, setSessionRules] = createSignal<SessionRule[]>([]);
  const [tasks, setTasks] = createSignal<TaskSnapshot[]>([]);
  const [tunnel, setTunnel] = createSignal<TunnelStatusSnapshot | null>(null);
  const [audit, setAudit] = createSignal<AuditEntry[]>([]);
  const [logs, setLogs] = createSignal<LogEntry[]>([]);
  const [update, setUpdate] = createSignal<UpdateStatusSnapshot | null>(null);
  const [logLevel, setLogLevel] = createSignal("ALL");
  const [sseConnected, setSseConnected] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);

  const loadApprovals = async () => {
    const res = await api.getApprovals();
    setPending(res.pending);
    setSessionRules(res.session_rules);
  };

  const loadConfig = async () => {
    const res = await api.getConfig();
    setConfig(res.config);
    setTokenConfigured(res.tunnel_token_configured);
    setConfigPath(res.config_path);
  };

  const loadLogs = async (lvl = logLevel()) => {
    const res = await api.getLogs(200, lvl);
    setLogs(res.entries);
  };

  const loadAll = async () => {
    try {
      setError(null);
      const [st, cfg, appr, tk, tun, au, lg, upd] = await Promise.all([
        api.getStatus(),
        api.getConfig(),
        api.getApprovals(),
        api.getTasks(),
        api.getTunnel(),
        api.getAudit(100),
        api.getLogs(200, logLevel()),
        api.getUpdate(),
      ]);
      setStatus(st);
      setConfig(cfg.config);
      setTokenConfigured(cfg.tunnel_token_configured);
      setConfigPath(cfg.config_path);
      setPending(appr.pending);
      setSessionRules(appr.session_rules);
      setTasks(tk.tasks);
      setTunnel(tun);
      setAudit(au.entries);
      setLogs(lg.entries);
      setUpdate(upd);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const toggleReadOnly = async () => {
    const cfg = config();
    if (!cfg) return;
    try {
      await api.updateConfig({
        workspaces: cfg.workspaces,
        allowed_hosts: cfg.allowed_hosts,
        approval: { ...cfg.approval, read_only: !cfg.approval.read_only },
        shell: cfg.shell,
      });
      await loadAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  onMount(() => {
    void loadAll();
    const es = new EventSource("/api/events");
    es.onopen = () => setSseConnected(true);
    es.onerror = () => setSseConnected(false);
    es.addEventListener("approval", () => {
      void loadApprovals();
      void api.getStatus().then(setStatus).catch(() => undefined);
    });

    const poll = window.setInterval(() => {
      if (tab() === "tasks") {
        void api.getTasks().then((r) => setTasks(r.tasks)).catch(() => undefined);
      } else if (tab() === "tunnel") {
        void api.getTunnel().then(setTunnel).catch(() => undefined);
      } else if (tab() === "audit") {
        void api.getAudit(100).then((r) => setAudit(r.entries)).catch(() => undefined);
      } else if (tab() === "logs") {
        void loadLogs().catch(() => undefined);
      } else if (tab() === "update") {
        void api.getUpdate().then(setUpdate).catch(() => undefined);
      }
    }, 2000);

    onCleanup(() => {
      es.close();
      window.clearInterval(poll);
    });
  });

  return (
    <div class="shell">
      <header class="topbar">
        <div class="brand">
          <h1>dev-bridge</h1>
          <Show when={status()}>
            {(s) => <span class="badge">v{s().version}</span>}
          </Show>
          <span class={`badge ${sseConnected() ? "ok" : "warn"}`}>
            {sseConnected() ? "Live SSE" : "Reconnecting"}
          </span>
        </div>

        <div class="topbar-actions">
          <Show when={status()}>
            {(s) => (
              <>
                <span class={`badge ${s().tunnel_state === "running" ? "ok" : s().tunnel_state === "error" ? "danger" : ""}`}>
                  Tunnel: {s().tunnel_state}
                </span>
                <span class="badge">{s().user}</span>
                <span class={`badge ${s().auth_enabled ? "ok" : "warn"}`}>
                  {s().auth_enabled ? "CF Access Auth" : "No Auth (Local)"}
                </span>
              </>
            )}
          </Show>
          <Show when={config()}>
            {(cfg) => (
              <button
                class={`btn ${cfg().approval.read_only ? "danger" : ""}`}
                onClick={toggleReadOnly}
              >
                {cfg().approval.read_only ? "Read-Only: ON" : "Read-Only: OFF"}
              </button>
            )}
          </Show>
        </div>
      </header>

      <Show when={error()}>
        <div class="banner error">{error()}</div>
      </Show>

      <nav class="tabs">
        <button
          class={`tab-btn ${tab() === "approvals" ? "active" : ""}`}
          onClick={() => setTab("approvals")}
        >
          Approvals ({pending().length})
        </button>
        <button
          class={`tab-btn ${tab() === "config" ? "active" : ""}`}
          onClick={() => {
            setTab("config");
            void loadConfig();
          }}
        >
          Config
        </button>
        <button
          class={`tab-btn ${tab() === "tunnel" ? "active" : ""}`}
          onClick={() => {
            setTab("tunnel");
            void api.getTunnel().then(setTunnel);
          }}
        >
          Tunnel ({tunnel()?.state ?? "stopped"})
        </button>
        <button
          class={`tab-btn ${tab() === "tasks" ? "active" : ""}`}
          onClick={() => {
            setTab("tasks");
            void api.getTasks().then((r) => setTasks(r.tasks));
          }}
        >
          Tasks ({tasks().length})
        </button>
        <button
          class={`tab-btn ${tab() === "audit" ? "active" : ""}`}
          onClick={() => {
            setTab("audit");
            void api.getAudit(100).then((r) => setAudit(r.entries));
          }}
        >
          Audit ({audit().length})
        </button>
        <button
          class={`tab-btn ${tab() === "logs" ? "active" : ""}`}
          onClick={() => {
            setTab("logs");
            void loadLogs();
          }}
        >
          Logs ({logs().length})
        </button>
        <button
          class={`tab-btn ${tab() === "update" ? "active" : ""}`}
          onClick={() => {
            setTab("update");
            void api.getUpdate().then(setUpdate);
          }}
        >
          Update
        </button>
      </nav>

      <Show when={tab() === "approvals"}>
        <ApprovalsTab
          pending={pending()}
          sessionRules={sessionRules()}
          onRefresh={() => void loadAll()}
        />
      </Show>
      <Show when={tab() === "config"}>
        <ConfigTab
          config={config()}
          configPath={configPath()}
          onSaved={() => void loadAll()}
        />
      </Show>
      <Show when={tab() === "tunnel"}>
        <TunnelTab
          config={config()}
          tokenConfigured={tokenConfigured()}
          tunnel={tunnel()}
          onRefresh={() => void loadAll()}
        />
      </Show>
      <Show when={tab() === "tasks"}>
        <TasksTab
          tasks={tasks()}
          onRefresh={() => void api.getTasks().then((r) => setTasks(r.tasks))}
        />
      </Show>
      <Show when={tab() === "audit"}>
        <AuditTab
          entries={audit()}
          onRefresh={() => void api.getAudit(100).then((r) => setAudit(r.entries))}
        />
      </Show>
      <Show when={tab() === "logs"}>
        <LogsTab
          entries={logs()}
          level={logLevel()}
          onLevelChange={(lvl) => {
            setLogLevel(lvl);
            void loadLogs(lvl);
          }}
          onRefresh={() => void loadLogs()}
        />
      </Show>
      <Show when={tab() === "update"}>
        <UpdateTab
          config={config()}
          update={update()}
          onRefresh={() => void loadAll()}
        />
      </Show>
    </div>
  );
}
