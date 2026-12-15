import { Show, createEffect, createSignal } from "solid-js";
import { api, type AppConfig, type TunnelStatusSnapshot } from "../api";
import { t, tunnelStateLabel } from "../i18n";

interface Props {
  config: AppConfig | null;
  tokenConfigured: boolean;
  tunnel: TunnelStatusSnapshot | null;
  onRefresh: () => void;
}

const linesToArray = (raw: string) =>
  raw
    .split(/\r?\n/)
    .map((s) => s.trim())
    .filter((s) => s.length > 0);

export function TunnelTab(props: Props) {
  const [enabled, setEnabled] = createSignal(false);
  const [bin, setBin] = createSignal("cloudflared");
  const [extraArgs, setExtraArgs] = createSignal("");
  const [tokenInput, setTokenInput] = createSignal("");
  const [clearToken, setClearToken] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [banner, setBanner] = createSignal<{ kind: "success" | "error"; text: string } | null>(null);

  createEffect(() => {
    const cfg = props.config;
    if (!cfg) return;
    setEnabled(cfg.tunnel.enabled);
    setBin(cfg.tunnel.cloudflared_bin);
    setExtraArgs(cfg.tunnel.extra_args.join("\n"));
  });

  const runAction = async (action: () => Promise<unknown>) => {
    setBusy(true);
    setBanner(null);
    try {
      await action();
      props.onRefresh();
    } catch (err) {
      setBanner({ kind: "error", text: err instanceof Error ? err.message : String(err) });
    } finally {
      setBusy(false);
    }
  };

  const saveSettings = async (e: Event) => {
    e.preventDefault();
    const cfg = props.config;
    if (!cfg) return;
    setBusy(true);
    setBanner(null);
    try {
      const resp = await api.updateConfig({
        workspaces: cfg.workspaces,
        allowed_hosts: cfg.allowed_hosts,
        approval: cfg.approval,
        shell: cfg.shell,
        tunnel: {
          enabled: enabled(),
          cloudflared_bin: bin(),
          extra_args: linesToArray(extraArgs()),
          token: tokenInput().trim() || undefined,
          clear_token: clearToken(),
        },
      });
      setTokenInput("");
      setClearToken(false);
      setBanner({ kind: "success", text: resp.message });
      props.onRefresh();
    } catch (err) {
      setBanner({ kind: "error", text: err instanceof Error ? err.message : String(err) });
    } finally {
      setBusy(false);
    }
  };

  const stateBadgeStyle = () => {
    const st = props.tunnel?.state;
    if (st === "running") {
      return "bg-emerald-500/10 text-emerald-700 dark:text-emerald-400 border-emerald-500/25";
    }
    if (st === "starting") {
      return "bg-amber-500/12 text-amber-700 dark:text-amber-300 border-amber-500/25";
    }
    if (st === "error") {
      return "bg-rose-500/10 text-rose-700 dark:text-rose-400 border-rose-500/25";
    }
    return "bg-[var(--v-subtle)] text-[var(--v-text-secondary)] border-[var(--v-border)]";
  };

  return (
    <div class="space-y-5 animate-view-enter">
      <Show when={banner()}>
        {(b) => (
          <div
            class={`animate-toast-in rounded-xl border px-4 py-3 text-xs sm:text-sm flex items-center justify-between gap-3 ${
              b().kind === "success"
                ? "border-emerald-500/30 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300"
                : "border-rose-500/30 bg-rose-500/10 text-rose-700 dark:text-rose-300"
            }`}
          >
            <div class="flex items-center gap-2">
              <span
                class={`text-base shrink-0 ${
                  b().kind === "success" ? "i-ri-checkbox-circle-line" : "i-ri-error-warning-line"
                }`}
              />
              <span>{b().text}</span>
            </div>
            <button
              type="button"
              aria-label={t("common.close")}
              onClick={() => setBanner(null)}
              class="opacity-70 hover:opacity-100 bg-transparent border-0 cursor-pointer"
            >
              <span class="i-ri-close-line text-base" />
            </button>
          </div>
        )}
      </Show>

      {/* Managed Tunnel Status */}
      <section class="v-card p-4 sm:p-5 space-y-4">
        <div class="flex flex-wrap items-center justify-between gap-3">
          <div class="flex flex-wrap items-center gap-2">
            <span class="i-ri-global-line text-base text-[var(--v-text-secondary)]" />
            <h2 class="text-sm font-semibold text-[var(--v-text)]">{t("tunnel.title")}</h2>
            <span
              class={`inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-full text-xs font-medium border ${stateBadgeStyle()}`}
            >
              <Show when={props.tunnel?.state === "running"}>
                <span class="relative flex h-1.5 w-1.5">
                  <span class="animate-pulse-ring absolute inline-flex h-full w-full rounded-full bg-emerald-500" />
                  <span class="relative inline-flex rounded-full h-1.5 w-1.5 bg-emerald-500" />
                </span>
              </Show>
              <span>{tunnelStateLabel(props.tunnel?.state)}</span>
            </span>
            <Show when={props.tunnel?.pid !== null && props.tunnel?.pid !== undefined}>
              <span class="px-2 py-0.5 rounded-full text-[11px] font-mono tabular-nums bg-[var(--v-subtle)] text-[var(--v-text-secondary)] border border-[var(--v-border)]">
                {t("tunnel.pid", { pid: props.tunnel!.pid! })}
              </span>
            </Show>
            <span
              class={`px-2 py-0.5 rounded-full text-[11px] font-medium border ${
                props.tokenConfigured
                  ? "bg-emerald-500/10 text-emerald-700 dark:text-emerald-400 border-emerald-500/20"
                  : "bg-amber-500/10 text-amber-700 dark:text-amber-400 border-amber-500/20"
              }`}
            >
              {props.tokenConfigured ? t("tunnel.tokenConfigured") : t("tunnel.noToken")}
            </span>
          </div>

          <div class="flex flex-wrap items-center gap-2">
            <button
              type="button"
              class="v-btn-success"
              disabled={busy()}
              onClick={() => void runAction(api.startTunnel)}
            >
              <span class="i-ri-play-line text-sm" />
              <span>{t("tunnel.start")}</span>
            </button>
            <button
              type="button"
              class="v-btn-primary"
              disabled={busy()}
              onClick={() => void runAction(api.restartTunnel)}
            >
              <span class="i-ri-restart-line text-sm" />
              <span>{t("tunnel.restart")}</span>
            </button>
            <button
              type="button"
              class="v-btn-danger"
              disabled={busy()}
              onClick={() => void runAction(api.stopTunnel)}
            >
              <span class="i-ri-stop-circle-line text-sm" />
              <span>{t("tunnel.stop")}</span>
            </button>
            <button type="button" class="v-btn" disabled={busy()} onClick={props.onRefresh}>
              <span class="i-ri-refresh-line text-xs" />
              <span>{t("common.refresh")}</span>
            </button>
          </div>
        </div>

        <Show when={props.tunnel?.last_error}>
          {(err) => (
            <div class="rounded-xl border border-rose-500/30 bg-rose-500/10 px-3.5 py-2.5 text-xs text-rose-700 dark:text-rose-300 flex items-center gap-2">
              <span class="i-ri-error-warning-line text-base shrink-0" />
              <span>{err()}</span>
            </div>
          )}
        </Show>

        <div class="rounded-xl border border-sky-500/25 bg-sky-500/8 px-3.5 py-3 text-xs text-[var(--v-text-secondary)] flex items-start gap-2.5 leading-relaxed">
          <span class="i-ri-information-line text-base text-sky-600 dark:text-sky-400 shrink-0 mt-0.5" />
          <div>
            <strong class="font-semibold text-[var(--v-text)]">{t("tunnel.hintTitle")}</strong>
            {t("tunnel.hintServiceType")}
            <code class="px-1.5 py-0.5 rounded bg-[var(--v-subtle)] border border-[var(--v-border)] font-mono text-[11px] text-[var(--v-text)]">
              HTTP
            </code>
            {t("tunnel.hintUrl")}
            <code class="px-1.5 py-0.5 rounded bg-[var(--v-subtle)] border border-[var(--v-border)] font-mono text-[11px] text-[var(--v-text)]">
              {props.config?.bind_addr ?? "127.0.0.1:8787"}
            </code>
            {t("tunnel.hintPathAndConfig")}
            <code class="px-1.5 py-0.5 rounded bg-[var(--v-subtle)] border border-[var(--v-border)] font-mono text-[11px] text-[var(--v-text)]">
              {t("nav.config")} → {t("config.allowedHostsShort")}
            </code>
            {t("tunnel.hintSuffix")}
          </div>
        </div>
      </section>

      {/* Tunnel Configuration */}
      <form class="v-card p-4 sm:p-5 space-y-4" onSubmit={saveSettings}>
        <div class="flex items-center gap-2">
          <span class="i-ri-settings-4-line text-base text-[var(--v-text-secondary)]" />
          <h3 class="text-sm font-semibold text-[var(--v-text)]">{t("tunnel.configTitle")}</h3>
        </div>

        <div class="grid grid-cols-1 md:grid-cols-2 gap-4">
          <label class="flex flex-col gap-1.5 text-xs text-[var(--v-text-secondary)]">
            <span>{t("tunnel.binPath")}</span>
            <input
              class="v-input font-mono text-xs"
              type="text"
              value={bin()}
              onInput={(e) => setBin(e.currentTarget.value)}
            />
          </label>
          <label class="flex flex-col gap-1.5 text-xs text-[var(--v-text-secondary)]">
            <span>{t("tunnel.tokenLabel")}</span>
            <input
              class="v-input font-mono text-xs"
              type="password"
              value={tokenInput()}
              onInput={(e) => setTokenInput(e.currentTarget.value)}
              placeholder={
                props.tokenConfigured
                  ? t("tunnel.tokenConfiguredPlaceholder")
                  : t("tunnel.tokenEmptyPlaceholder")
              }
            />
          </label>
        </div>

        <label class="flex flex-col gap-1.5 text-xs text-[var(--v-text-secondary)]">
          <span>{t("tunnel.extraArgs")}</span>
          <textarea
            class="v-input font-mono text-xs min-h-20 resize-y"
            value={extraArgs()}
            onInput={(e) => setExtraArgs(e.currentTarget.value)}
          />
        </label>

        <div class="flex flex-wrap items-center gap-4">
          <label class="flex items-center gap-2 cursor-pointer text-xs text-[var(--v-text)]">
            <input
              type="checkbox"
              class="rounded border-[var(--v-border)] accent-sky-600 w-4 h-4 cursor-pointer"
              checked={enabled()}
              onChange={(e) => setEnabled(e.currentTarget.checked)}
            />
            <span>{t("tunnel.autoStart")}</span>
          </label>
          <Show when={props.tokenConfigured}>
            <label class="flex items-center gap-2 cursor-pointer text-xs text-rose-700 dark:text-rose-400">
              <input
                type="checkbox"
                class="rounded border-[var(--v-border)] accent-rose-600 w-4 h-4 cursor-pointer"
                checked={clearToken()}
                onChange={(e) => setClearToken(e.currentTarget.checked)}
              />
              <span>{t("tunnel.clearToken")}</span>
            </label>
          </Show>
        </div>

        <div class="flex items-center justify-end pt-2 border-t border-[var(--v-border)]">
          <button class="v-btn-primary" type="submit" disabled={busy()}>
            <span class="i-ri-save-line text-sm" />
            <span>{t("tunnel.saveSettings")}</span>
          </button>
        </div>
      </form>

      {/* Recent cloudflared Logs */}
      <section class="v-card p-4 sm:p-5 space-y-3">
        <div class="flex items-center gap-2">
          <span class="i-ri-terminal-line text-base text-[var(--v-text-secondary)]" />
          <h3 class="text-sm font-semibold text-[var(--v-text)]">{t("tunnel.recentLogsTitle")}</h3>
        </div>
        <Show
          when={(props.tunnel?.recent_logs.length ?? 0) > 0}
          fallback={<p class="text-xs text-[var(--v-text-muted)]">{t("tunnel.noLogs")}</p>}
        >
          <pre class="rounded-lg border border-[var(--v-border)] bg-[var(--v-subtle)] p-3 text-xs font-mono text-[var(--v-text-secondary)] overflow-x-auto max-h-72 whitespace-pre-wrap break-words">
            {props.tunnel?.recent_logs.join("\n")}
          </pre>
        </Show>
      </section>
    </div>
  );
}
