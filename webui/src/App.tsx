import { Show, createEffect, createSignal, onCleanup, onMount } from "solid-js";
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
import { Header, type NotifyState } from "./components/Header";
import { LogsTab } from "./components/LogsTab";
import { MobileNav } from "./components/MobileNav";
import { NAV_ITEMS, type TabKey } from "./components/nav";
import { TasksTab } from "./components/TasksTab";
import { TunnelTab } from "./components/TunnelTab";
import { UpdateTab } from "./components/UpdateTab";
import { t } from "./i18n";

type ApprovalSseEvent =
  | { type: "requested"; approval: PendingApprovalView }
  | { type: "resolved"; id: string; outcome: string; reviewer: string }
  | { type: "expired"; id: string }
  | { type: "rules_changed" };

const VALID_TABS = new Set<string>(NAV_ITEMS.map((i) => i.key));
const NOTIFY_STORAGE_KEY = "dev-bridge-notify";

function readTabFromHash(): TabKey {
  const raw = window.location.hash.replace(/^#\/?/, "").trim();
  return VALID_TABS.has(raw) ? (raw as TabKey) : "approvals";
}

function initialNotifyState(): NotifyState {
  if (typeof window === "undefined" || !("Notification" in window)) {
    return "unsupported";
  }
  if (Notification.permission === "denied") return "denied";
  if (
    Notification.permission === "granted" &&
    window.localStorage.getItem(NOTIFY_STORAGE_KEY) === "on"
  ) {
    return "enabled";
  }
  return "muted";
}

export function App() {
  const [tab, setTab] = createSignal<TabKey>(readTabFromHash());
  const [notifyState, setNotifyState] = createSignal<NotifyState>(initialNotifyState());
  const [status, setStatus] = createSignal<StatusResponse | null>(null);
  const [config, setConfig] = createSignal<AppConfig | null>(null);
  const [tokenConfigured, setTokenConfigured] = createSignal(false);
  const [configPath, setConfigPath] = createSignal<string | null>(null);
  const [pending, setPending] = createSignal<PendingApprovalView[]>([]);
  const [sessionRules, setSessionRules] = createSignal<SessionRule[]>([]);
  const [tasks, setTasks] = createSignal<TaskSnapshot[]>([]);
  const [tasksLoaded, setTasksLoaded] = createSignal(false);
  const [tunnel, setTunnel] = createSignal<TunnelStatusSnapshot | null>(null);
  const [audit, setAudit] = createSignal<AuditEntry[]>([]);
  const [logs, setLogs] = createSignal<LogEntry[]>([]);
  const [update, setUpdate] = createSignal<UpdateStatusSnapshot | null>(null);
  const [logLevel, setLogLevel] = createSignal("ALL");
  const [sseConnected, setSseConnected] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);

  const loadStatus = async () => {
    const st = await api.getStatus();
    setStatus(st);
  };

  const loadApprovals = async () => {
    const res = await api.getApprovals();
    setPending(res.pending);
    setSessionRules(res.session_rules);
    setStatus((prev) =>
      prev ? { ...prev, pending_approvals: res.pending.length } : prev,
    );
  };

  const loadConfig = async () => {
    const res = await api.getConfig();
    setConfig(res.config);
    setTokenConfigured(res.tunnel_token_configured);
    setConfigPath(res.config_path);
  };

  const loadTasks = async () => {
    const res = await api.getTasks();
    setTasks(res.tasks);
    setTasksLoaded(true);
  };

  const loadTunnel = async () => {
    const res = await api.getTunnel();
    setTunnel(res);
    setStatus((prev) => (prev ? { ...prev, tunnel_state: res.state } : prev));
  };

  const loadAudit = async () => {
    const res = await api.getAudit(100);
    setAudit(res.entries);
  };

  const loadLogs = async (lvl = logLevel()) => {
    const res = await api.getLogs(200, lvl);
    setLogs(res.entries);
  };

  const loadUpdate = async () => {
    const res = await api.getUpdate();
    setUpdate(res);
  };

  const loadInitial = async () => {
    try {
      setError(null);
      const [st, cfg, appr, upd] = await Promise.all([
        api.getStatus(),
        api.getConfig(),
        api.getApprovals(),
        api.getUpdate(),
      ]);
      setStatus(st);
      setConfig(cfg.config);
      setTokenConfigured(cfg.tunnel_token_configured);
      setConfigPath(cfg.config_path);
      setPending(appr.pending);
      setSessionRules(appr.session_rules);
      setUpdate(upd);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const refreshTab = (target: TabKey) => {
    if (target === "approvals") {
      void Promise.all([loadApprovals(), loadStatus()]).catch(() => undefined);
    } else if (target === "config") {
      void loadConfig().catch(() => undefined);
    } else if (target === "tunnel") {
      void loadTunnel().catch(() => undefined);
    } else if (target === "tasks") {
      void loadTasks().catch(() => undefined);
    } else if (target === "audit") {
      void loadAudit().catch(() => undefined);
    } else if (target === "logs") {
      void loadLogs().catch(() => undefined);
    } else if (target === "update") {
      void loadUpdate().catch(() => undefined);
    }
  };

  const toggleNotify = async () => {
    if (!("Notification" in window)) return;
    if (notifyState() === "enabled") {
      window.localStorage.setItem(NOTIFY_STORAGE_KEY, "off");
      setNotifyState("muted");
      return;
    }
    if (Notification.permission === "granted") {
      window.localStorage.setItem(NOTIFY_STORAGE_KEY, "on");
      setNotifyState("enabled");
      return;
    }
    if (Notification.permission === "denied") {
      setNotifyState("denied");
      return;
    }
    const perm = await Notification.requestPermission();
    if (perm === "granted") {
      window.localStorage.setItem(NOTIFY_STORAGE_KEY, "on");
      setNotifyState("enabled");
    } else if (perm === "denied") {
      setNotifyState("denied");
    }
  };

  const maybeNotifyApproval = (approval: PendingApprovalView) => {
    if (notifyState() !== "enabled" || !document.hidden) return;
    if (!("Notification" in window) || Notification.permission !== "granted") return;
    try {
      const note = new Notification(t("approvals.notifyTitle"), {
        body: `[${approval.request.action}] ${approval.request.summary}`,
        tag: approval.id,
      });
      note.onclick = () => {
        window.focus();
        selectTab("approvals");
        note.close();
      };
    } catch {
      // Ignore Notification constructor failures in restricted browser contexts.
    }
  };

  const applyApprovalSseEvent = (raw: string) => {
    try {
      const ev = JSON.parse(raw) as ApprovalSseEvent;
      if (ev.type === "requested") {
        setPending((prev) => {
          const next = prev.filter((item) => item.id !== ev.approval.id);
          next.push(ev.approval);
          next.sort((a, b) => Date.parse(a.created_at) - Date.parse(b.created_at));
          setStatus((st) => (st ? { ...st, pending_approvals: next.length } : st));
          return next;
        });
        maybeNotifyApproval(ev.approval);
      } else if (ev.type === "resolved" || ev.type === "expired") {
        setPending((prev) => {
          const next = prev.filter((item) => item.id !== ev.id);
          setStatus((st) => (st ? { ...st, pending_approvals: next.length } : st));
          return next;
        });
      } else if (ev.type === "rules_changed") {
        void loadApprovals().catch(() => undefined);
      }
    } catch {
      void loadApprovals().catch(() => undefined);
    }
  };

  const toggleReadOnly = async () => {
    const cfg = config();
    if (!cfg) return;
    try {
      const updated = await api.updateConfig({
        workspaces: cfg.workspaces,
        allowed_hosts: cfg.allowed_hosts,
        approval: { ...cfg.approval, read_only: !cfg.approval.read_only },
        shell: cfg.shell,
      });
      setConfig(updated.config);
      setTokenConfigured(updated.tunnel_token_configured);
      setStatus((prev) =>
        prev ? { ...prev, read_only: updated.config.approval.read_only } : prev,
      );
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const selectTab = (next: TabKey) => {
    setTab(next);
    if (window.location.hash !== `#${next}`) {
      window.history.replaceState(null, "", `#${next}`);
    }
    refreshTab(next);
  };

  createEffect(() => {
    const count = pending().length;
    document.title = count > 0 ? `(${count}) dev-bridge` : "dev-bridge";
  });

  onMount(() => {
    void loadInitial().then(() => {
      const initial = tab();
      if (initial !== "approvals" && initial !== "config" && initial !== "update") {
        refreshTab(initial);
      }
    });
    const onHashChange = () => {
      const next = readTabFromHash();
      if (next !== tab()) {
        setTab(next);
        refreshTab(next);
      }
    };
    window.addEventListener("hashchange", onHashChange);
    let hasConnectedOnce = false;
    const es = new EventSource("/api/events");
    es.onopen = () => {
      setSseConnected(true);
      if (hasConnectedOnce) {
        void Promise.all([loadApprovals(), loadStatus()]).catch(() => undefined);
      }
      hasConnectedOnce = true;
    };
    es.onerror = () => setSseConnected(false);
    es.addEventListener("approval", (ev) => {
      applyApprovalSseEvent((ev as MessageEvent<string>).data);
    });
    es.addEventListener("resync", () => {
      void Promise.all([loadApprovals(), loadStatus()]).catch(() => undefined);
    });

    const poll = window.setInterval(() => {
      if (document.hidden) return;
      const active = tab();
      if (active === "tasks") {
        void loadTasks().catch(() => undefined);
      } else if (active === "tunnel") {
        void loadTunnel().catch(() => undefined);
      } else if (active === "audit") {
        void loadAudit().catch(() => undefined);
      } else if (active === "logs") {
        void loadLogs().catch(() => undefined);
      } else if (active === "update") {
        void loadUpdate().catch(() => undefined);
      }
    }, 2000);

    const onVisibilityChange = () => {
      if (!document.hidden) {
        refreshTab(tab());
      }
    };
    document.addEventListener("visibilitychange", onVisibilityChange);

    onCleanup(() => {
      es.close();
      window.clearInterval(poll);
      window.removeEventListener("hashchange", onHashChange);
      document.removeEventListener("visibilitychange", onVisibilityChange);
    });
  });

  const runningTasksCount = () =>
    tasksLoaded()
      ? tasks().filter((t) => t.status === "running").length
      : (status()?.running_tasks ?? 0);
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
        notifyState={notifyState()}
        onToggleNotify={() => void toggleNotify()}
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
            onRefresh={() =>
              void Promise.all([loadApprovals(), loadStatus()]).catch(() => undefined)
            }
          />
        </Show>

        <Show when={tab() === "config"}>
          <ConfigTab
            config={config()}
            configPath={configPath()}
            onSaved={() =>
              void Promise.all([loadConfig(), loadStatus()]).catch(() => undefined)
            }
          />
        </Show>

        <Show when={tab() === "tunnel"}>
          <TunnelTab
            config={config()}
            tokenConfigured={tokenConfigured()}
            tunnel={tunnel()}
            onRefresh={() =>
              void Promise.all([loadTunnel(), loadConfig()]).catch(() => undefined)
            }
          />
        </Show>

        <Show when={tab() === "tasks"}>
          <TasksTab
            tasks={tasks()}
            onRefresh={() => void loadTasks().catch(() => undefined)}
          />
        </Show>

        <Show when={tab() === "audit"}>
          <AuditTab
            entries={audit()}
            onRefresh={() => void loadAudit().catch(() => undefined)}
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
            onRefresh={() =>
              void Promise.all([loadUpdate(), loadConfig()]).catch(() => undefined)
            }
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
