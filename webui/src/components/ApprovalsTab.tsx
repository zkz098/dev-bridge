import { For, Show, createEffect, createSignal, onCleanup } from "solid-js";
import {
  api,
  type AppConfig,
  type PendingApprovalView,
  type ResolutionKind,
  type SessionRule,
  type StatusResponse,
} from "../api";
import { t, tunnelStateLabel } from "../i18n";

interface Props {
  pending: PendingApprovalView[];
  sessionRules: SessionRule[];
  status: StatusResponse | null;
  config: AppConfig | null;
  onRefresh: () => void;
}

export function ApprovalsTab(props: Props) {
  const [nowMs, setNowMs] = createSignal(Date.now());
  const [reasons, setReasons] = createSignal<Record<string, string>>({});
  const [rules, setRules] = createSignal<Record<string, string>>({});
  const [busyId, setBusyId] = createSignal<string | null>(null);
  const [error, setError] = createSignal<string | null>(null);

  createEffect(() => {
    if (props.pending.length === 0) return;
    setNowMs(Date.now());
    const timer = window.setInterval(() => setNowMs(Date.now()), 1000);
    onCleanup(() => window.clearInterval(timer));
  });

  createEffect(() => {
    if (props.pending.length === 0) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.metaKey || e.ctrlKey || e.altKey) return;
      const target = e.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT" ||
          target.isContentEditable)
      ) {
        return;
      }
      const top = props.pending[0];
      if (!top || busyId() === top.id) return;
      const key = e.key.toLowerCase();
      if (key === "a") {
        e.preventDefault();
        void resolve(top, "approve_once");
      } else if (key === "s") {
        e.preventDefault();
        void resolve(top, "approve_session");
      } else if (key === "d") {
        e.preventDefault();
        void resolve(top, "deny");
      }
    };
    window.addEventListener("keydown", onKeyDown);
    onCleanup(() => window.removeEventListener("keydown", onKeyDown));
  });

  const remainingSecs = (expiresAt: string) => {
    const diff = Math.floor((Date.parse(expiresAt) - nowMs()) / 1000);
    return Math.max(0, diff);
  };

  const resolve = async (item: PendingApprovalView, decision: ResolutionKind) => {
    setBusyId(item.id);
    setError(null);
    try {
      await api.resolveApproval(item.id, {
        decision,
        reason: reasons()[item.id],
        session_rule: rules()[item.id] ?? item.suggested_rule ?? undefined,
      });
      props.onRefresh();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyId(null);
    }
  };

  const removeRule = async (idx: number) => {
    setError(null);
    try {
      await api.removeSessionRule(idx);
      props.onRefresh();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const clearRules = async () => {
    setError(null);
    try {
      await api.clearSessionRules();
      props.onRefresh();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const extraDetails = (details: Record<string, unknown>) =>
    Object.fromEntries(Object.entries(details).filter(([k]) => k !== "diff"));

  const policyTitle = () => {
    if (props.config?.approval.read_only || props.status?.read_only) {
      return t("approvals.policyReadOnly");
    }
    return props.config?.approval.mode ?? "—";
  };

  const policySub = () => {
    if (!props.status) return t("approvals.loadingStatus");
    return `${props.status.auth_enabled ? t("common.authCfAccess") : t("common.authLocal")} · ${props.status.user}`;
  };

  return (
    <div class="space-y-5 animate-view-enter">
      {/* Compact KPI Strip */}
      <div class="grid grid-cols-2 lg:grid-cols-4 gap-3 sm:gap-4">
        <KpiCard
          delay={0}
          title={t("approvals.kpiPending")}
          value={String(props.pending.length)}
          sub={
            props.pending.length > 0
              ? t("approvals.kpiPendingSubActive")
              : t("approvals.kpiPendingSubClear")
          }
          icon="i-ri-shield-check-line"
          accent={
            props.pending.length > 0
              ? "text-amber-600 dark:text-amber-400 bg-amber-500/12"
              : "text-emerald-600 dark:text-emerald-400 bg-emerald-500/10"
          }
          highlight={props.pending.length > 0}
        />
        <KpiCard
          delay={50}
          title={t("approvals.kpiSessionRules")}
          value={String(props.sessionRules.length)}
          sub={t("approvals.kpiSessionRulesSub")}
          icon="i-ri-key-2-line"
          accent="text-sky-600 dark:text-sky-400 bg-sky-500/10"
        />
        <KpiCard
          delay={100}
          title={t("approvals.kpiRunningTasks")}
          value={String(props.status?.running_tasks ?? 0)}
          sub={t("approvals.kpiTunnelSub", {
            state: tunnelStateLabel(props.status?.tunnel_state),
          })}
          icon="i-ri-terminal-box-line"
          accent="text-violet-600 dark:text-violet-400 bg-violet-500/10"
        />
        <KpiCard
          delay={150}
          title={t("approvals.kpiPolicyMode")}
          value={policyTitle()}
          sub={policySub()}
          icon={
            props.config?.approval.read_only || props.status?.read_only
              ? "i-ri-lock-2-line"
              : "i-ri-shield-keyhole-line"
          }
          accent={
            props.config?.approval.read_only || props.status?.read_only
              ? "text-rose-600 dark:text-rose-400 bg-rose-500/10"
              : "text-emerald-600 dark:text-emerald-400 bg-emerald-500/10"
          }
          monoValue
        />
      </div>

      <Show when={error()}>
        {(err) => (
          <div class="animate-toast-in rounded-xl border border-rose-500/30 bg-rose-500/10 px-4 py-3 text-xs sm:text-sm text-rose-700 dark:text-rose-300 flex items-center gap-2">
            <span class="i-ri-error-warning-line text-base shrink-0" />
            <span>{err()}</span>
          </div>
        )}
      </Show>

      {/* Pending Approvals Card */}
      <section class="v-card p-4 sm:p-5 space-y-4">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <div class="flex items-center gap-2">
            <span class="i-ri-inbox-unarchive-line text-base text-[var(--v-text-secondary)]" />
            <h2 class="text-sm font-semibold text-[var(--v-text)]">
              {t("approvals.sectionPending")}
            </h2>
            <span class="px-2 py-0.5 rounded-full text-[11px] font-medium tabular-nums bg-[var(--v-subtle)] text-[var(--v-text-secondary)] border border-[var(--v-border)]">
              {props.pending.length}
            </span>
          </div>
          <div class="flex items-center gap-2">
            <Show when={props.pending.length > 0}>
              <span class="hidden sm:inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-[11px] bg-[var(--v-subtle)] text-[var(--v-text-muted)] border border-[var(--v-border)]">
                <span class="i-ri-keyboard-line text-xs" />
                <span>{t("approvals.shortcutsHint")}</span>
              </span>
            </Show>
            <button type="button" class="v-btn" onClick={props.onRefresh}>
              <span class="i-ri-refresh-line text-xs" />
              <span>{t("common.refresh")}</span>
            </button>
          </div>
        </div>

        <Show
          when={props.pending.length > 0}
          fallback={
            <div class="py-10 px-4 text-center rounded-xl border border-dashed border-[var(--v-border)] bg-[var(--v-subtle)]/50">
              <div class="w-10 h-10 rounded-full bg-emerald-500/10 text-emerald-600 dark:text-emerald-400 flex items-center justify-center mx-auto mb-2.5">
                <span class="i-ri-shield-check-line text-xl" />
              </div>
              <p class="text-sm font-medium text-[var(--v-text)]">
                {t("approvals.emptyTitle")}
              </p>
              <p class="text-xs text-[var(--v-text-muted)] mt-1 max-w-md mx-auto">
                {t("approvals.emptyDesc")}
              </p>
            </div>
          }
        >
          <div class="space-y-3.5">
            <For each={props.pending}>
              {(item) => {
                const restDetails = () => extraDetails(item.request.details);
                return (
                  <div class="v-card-elevated p-4 space-y-3 animate-card-enter">
                    <div class="flex flex-wrap items-center justify-between gap-2">
                      <div class="flex flex-wrap items-center gap-2">
                        <span class="inline-flex items-center gap-1 px-2.5 py-0.5 rounded-full text-xs font-medium bg-amber-500/12 text-amber-700 dark:text-amber-300 border border-amber-500/25 font-mono">
                          <span class="i-ri-flashlight-line text-xs" />
                          {item.request.action}
                        </span>
                        <span class="inline-flex items-center gap-1 px-2.5 py-0.5 rounded-full text-xs font-medium bg-[var(--v-subtle)] text-[var(--v-text-secondary)] border border-[var(--v-border)] font-mono">
                          <span class="i-ri-robot-2-line text-xs" />
                          {item.request.actor}
                        </span>
                      </div>
                      <span class="inline-flex items-center gap-1 px-2.5 py-0.5 rounded-full text-xs font-medium tabular-nums bg-rose-500/10 text-rose-700 dark:text-rose-400 border border-rose-500/25">
                        <span class="i-ri-timer-line text-xs" />
                        {t("approvals.expiresIn", { secs: remainingSecs(item.expires_at) })}
                      </span>
                    </div>

                    <pre class="rounded-lg border border-[var(--v-border)] bg-[var(--v-subtle)] px-3 py-2.5 text-xs font-mono text-[var(--v-text)] overflow-x-auto whitespace-pre-wrap break-words">
                      {item.request.summary}
                    </pre>

                    <Show when={typeof item.request.details?.diff === "string"}>
                      <div class="diff-box">
                        <For each={String(item.request.details.diff).split("\n")}>
                          {(line) => {
                            const cls =
                              line.startsWith("+++") || line.startsWith("---")
                                ? "diff-meta"
                                : line.startsWith("@@")
                                  ? "diff-hunk"
                                  : line.startsWith("+")
                                    ? "diff-add"
                                    : line.startsWith("-")
                                      ? "diff-del"
                                      : "diff-ctx";
                            return <div class={`diff-line ${cls}`}>{line || " "}</div>;
                          }}
                        </For>
                      </div>
                    </Show>

                    <Show when={Object.keys(restDetails()).length > 0}>
                      <pre class="rounded-lg border border-[var(--v-border)] bg-[var(--v-subtle)] px-3 py-2 text-xs font-mono text-[var(--v-text-secondary)] overflow-x-auto max-h-56 whitespace-pre-wrap break-words">
                        {JSON.stringify(restDetails(), null, 2)}
                      </pre>
                    </Show>

                    <div class="grid grid-cols-1 md:grid-cols-2 gap-3 pt-1">
                      <Show when={item.request.action === "run_command"}>
                        <label class="flex flex-col gap-1.5 text-xs text-[var(--v-text-secondary)]">
                          <span>{t("approvals.sessionPrefixLabel")}</span>
                          <input
                            class="v-input font-mono text-xs"
                            type="text"
                            value={rules()[item.id] ?? item.suggested_rule ?? ""}
                            onInput={(e) =>
                              setRules((prev) => ({ ...prev, [item.id]: e.currentTarget.value }))
                            }
                            placeholder={t("approvals.sessionPrefixPlaceholder")}
                          />
                        </label>
                      </Show>
                      <label
                        class={`flex flex-col gap-1.5 text-xs text-[var(--v-text-secondary)] ${
                          item.request.action === "run_command" ? "" : "md:col-span-2"
                        }`}
                      >
                        <span>{t("approvals.denialReasonLabel")}</span>
                        <input
                          class="v-input text-xs"
                          type="text"
                          value={reasons()[item.id] ?? ""}
                          onInput={(e) =>
                            setReasons((prev) => ({ ...prev, [item.id]: e.currentTarget.value }))
                          }
                          placeholder={t("approvals.denialReasonPlaceholder")}
                        />
                      </label>
                    </div>

                    <div class="flex flex-wrap items-center gap-2 pt-1">
                      <button
                        type="button"
                        class="v-btn-success"
                        disabled={busyId() === item.id}
                        onClick={() => void resolve(item, "approve_once")}
                      >
                        <span class="i-ri-check-line text-sm" />
                        <span>{t("approvals.approveOnce")}</span>
                      </button>
                      <button
                        type="button"
                        class="v-btn-primary"
                        disabled={busyId() === item.id}
                        onClick={() => void resolve(item, "approve_session")}
                      >
                        <span class="i-ri-shield-check-line text-sm" />
                        <span>{t("approvals.approveSession")}</span>
                      </button>
                      <button
                        type="button"
                        class="v-btn-danger"
                        disabled={busyId() === item.id}
                        onClick={() => void resolve(item, "deny")}
                      >
                        <span class="i-ri-close-circle-line text-sm" />
                        <span>{t("approvals.deny")}</span>
                      </button>
                    </div>
                  </div>
                );
              }}
            </For>
          </div>
        </Show>
      </section>

      {/* Session Allow Rules Card */}
      <section class="v-card p-4 sm:p-5 space-y-3">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <div class="flex items-center gap-2">
            <span class="i-ri-key-2-line text-base text-[var(--v-text-secondary)]" />
            <h3 class="text-sm font-semibold text-[var(--v-text)]">
              {t("approvals.sectionSessionRules")}
            </h3>
            <span class="px-2 py-0.5 rounded-full text-[11px] font-medium tabular-nums bg-[var(--v-subtle)] text-[var(--v-text-secondary)] border border-[var(--v-border)]">
              {props.sessionRules.length}
            </span>
          </div>
          <Show when={props.sessionRules.length > 0}>
            <button type="button" class="v-btn-danger-soft" onClick={() => void clearRules()}>
              <span class="i-ri-delete-bin-6-line text-xs" />
              <span>{t("approvals.clearAll")}</span>
            </button>
          </Show>
        </div>

        <Show
          when={props.sessionRules.length > 0}
          fallback={
            <p class="text-xs text-[var(--v-text-muted)]">{t("approvals.noSessionRules")}</p>
          }
        >
          <div class="flex flex-wrap gap-2">
            <For each={props.sessionRules}>
              {(rule, idx) => (
                <span class="inline-flex items-center gap-1.5 pl-2.5 pr-1.5 py-1 rounded-full text-xs bg-emerald-500/10 text-emerald-700 dark:text-emerald-300 border border-emerald-500/25">
                  <code class="font-mono text-[11px]">
                    {rule.kind}: {rule.value}
                  </code>
                  <button
                    type="button"
                    aria-label={t("approvals.removeRuleAria")}
                    onClick={() => void removeRule(idx())}
                    class="w-4 h-4 rounded-full inline-flex items-center justify-center hover:bg-emerald-500/20 bg-transparent border-0 cursor-pointer text-current"
                  >
                    <span class="i-ri-close-line text-xs" />
                  </button>
                </span>
              )}
            </For>
          </div>
        </Show>
      </section>
    </div>
  );
}

function KpiCard(props: {
  title: string;
  value: string;
  sub: string;
  icon: string;
  accent: string;
  delay: number;
  highlight?: boolean;
  monoValue?: boolean;
}) {
  return (
    <div
      class={`animate-card-enter v-card p-3.5 sm:p-4 flex flex-col justify-between gap-2 hover:border-[var(--v-border-hover)] ${
        props.highlight ? "ring-1 ring-amber-500/30" : ""
      }`}
      style={{ "animation-delay": `${props.delay}ms` }}
    >
      <div class="flex items-center justify-between gap-2">
        <span class="text-xs font-medium text-[var(--v-text-secondary)] truncate">
          {props.title}
        </span>
        <span class={`w-7 h-7 rounded-lg flex items-center justify-center shrink-0 ${props.accent}`}>
          <span class={`${props.icon} text-sm`} />
        </span>
      </div>
      <div>
        <div
          class={`text-lg sm:text-xl font-semibold tracking-tight text-[var(--v-text)] truncate ${
            props.monoValue ? "font-mono text-sm sm:text-base" : "tabular-nums"
          }`}
        >
          {props.value}
        </div>
        <div class="text-[11px] text-[var(--v-text-muted)] truncate mt-0.5">{props.sub}</div>
      </div>
    </div>
  );
}
