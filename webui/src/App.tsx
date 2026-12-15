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
import { Header } from "./components/Header";
import { LogsTab } from "./components/LogsTab";
import { MobileNav } from "./components/MobileNav";
import type { TabKey } from "./components/nav";
import { TasksTab } from "./components/TasksTab";
import { TunnelTab } from "./components/TunnelTab";
import { UpdateTab } from "./components/UpdateTab";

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

  const selectTab = (next: TabKey) => {
    setTab(next);
    if (next === "config") {
      void loadConfig().catch(() => undefined);
    } else if (next === "tunnel") {
      void api.getTunnel().then(setTunnel).catch(() => undefined);
    } else if (next === "tasks") {
      void api.getTasks().then((r) => setTasks(r.tasks)).catch(() => undefined);
    } else if (next === "audit") {
      void api.getAudit(100).then((r) => setAudit(r.entries)).catch(() => undefined);
    } else if (next === "logs") {
      void loadLogs().catch(() => undefined);
    } else if (next === "update") {
      void api.getUpdate().then(setUpdate).catch(() => undefined);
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

  const runningTasksCount = () => tasks().filter((t) => t.status === "running").length;
  const updateAvailable = () => {
    const st = update()?.state;
    return st === "update_available" || st === "installed_restart_required";
  };

  return (
    <div class="min-h-screen flex flex-col vercel-grid-bg">
      <Header
        tab={tab()}
        onSelectTab={selectTab}
        sseConnected={sseConnected()}
        status={status()}
        pendingCount={pending().length}
        runningTasks={runningTasksCount()}
        tunnelState={tunnel()?.state ?? status()?.tunnel_state}
        updateAvailable={updateAvailable()}
        readOnly={config()?.approval.read_only}
        hasConfig={Boolean(config())}
        onToggleReadOnly={() => void toggleReadOnly()}
      />

      <main class="flex-1 w-full max-w-7xl mx-auto px-4 sm:px-6 pt-5 pb-24 lg:pb-10 space-y-5">
        <Show when={error()}>
          {(err) => (
            <div class="animate-toast-in rounded-xl border border-rose-500/30 bg-rose-500/10 px-4 py-3 text-xs sm:text-sm text-rose-700 dark:text-rose-300 flex items-center justify-between gap-3">
              <div class="flex items-center gap-2 min-w-0">
                <span class="i-ri-error-warning-line text-base shrink-0" />
                <span class="break-words">{err()}</span>
              </div>
              <button
                type="button"
                onClick={() => setError(null)}
                class="text-xs opacity-75 hover:opacity-100 bg-transparent border-0 cursor-pointer shrink-0"
              >
                <span class="i-ri-close-line text-base" />
              </button>
            </div>
          )}
        </Show>

        <Show when={tab() === "approvals"}>
          <ApprovalsTab
            pending={pending()}
            sessionRules={sessionRules()}
            status={status()}
            config={config()}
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
      </main>

      <MobileNav
        tab={tab()}
        onSelectTab={selectTab}
        pendingCount={pending().length}
        updateAvailable={updateAvailable()}
      />
    </div>
  );
}
