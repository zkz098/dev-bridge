import { Show, createEffect, createSignal } from "solid-js";
import { api, type AppConfig, type UpdateStatusSnapshot } from "../api";
import { t, updateStateLabel } from "../i18n";

interface Props {
  config: AppConfig | null;
  update: UpdateStatusSnapshot | null;
  onRefresh: () => void;
}

const linesToArray = (raw: string) =>
  raw
    .split(/\r?\n/)
    .map((s) => s.trim())
    .filter((s) => s.length > 0);

const formatBytes = (bytes: number) => {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
};

export function UpdateTab(props: Props) {
  const [manifestUrl, setManifestUrl] = createSignal("");
  const [prefixes, setPrefixes] = createSignal("");
  const [pinsFile, setPinsFile] = createSignal("");
  const [epochFile, setEpochFile] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [banner, setBanner] = createSignal<{ kind: "success" | "error"; text: string } | null>(null);

  createEffect(() => {
    const cfg = props.config?.update;
    if (!cfg) return;
    setManifestUrl(cfg.manifest_url);
    setPrefixes(cfg.allowed_url_prefixes.join("\n"));
    setPinsFile(cfg.pins_file ?? "");
    setEpochFile(cfg.epoch_file ?? "");
  });

  const runAction = async (action: () => Promise<UpdateStatusSnapshot>) => {
    setBusy(true);
    setBanner(null);
    try {
      await action();
      props.onRefresh();
    } catch (err) {
      setBanner({ kind: "error", text: err instanceof Error ? err.message : String(err) });
      props.onRefresh();
    } finally {
      setBusy(false);
    }
  };

  const saveConfig = async (e: Event) => {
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
        update: {
          manifest_url: manifestUrl().trim(),
          allowed_url_prefixes: linesToArray(prefixes()),
          pins_file: pinsFile().trim() || null,
          epoch_file: epochFile().trim() || null,
          max_archive_bytes: cfg.update.max_archive_bytes,
        },
      });
      setBanner({ kind: "success", text: resp.message });
      props.onRefresh();
    } catch (err) {
      setBanner({ kind: "error", text: err instanceof Error ? err.message : String(err) });
    } finally {
      setBusy(false);
    }
  };

  const progressPct = () => {
    const u = props.update;
    if (!u || !u.total_bytes || u.total_bytes <= 0) return 0;
    return Math.min(100, Math.round((u.downloaded_bytes / u.total_bytes) * 100));
  };

  const stateBadgeStyle = () => {
    const st = props.update?.state;
    if (st === "up_to_date" || st === "installed_restart_required") {
      return "bg-emerald-500/10 text-emerald-700 dark:text-emerald-400 border-emerald-500/20";
    }
    if (st === "update_available" || st === "downloading" || st === "checking") {
      return "bg-amber-500/12 text-amber-700 dark:text-amber-300 border-amber-500/25";
    }
    if (st === "error") {
      return "bg-rose-500/10 text-rose-700 dark:text-rose-400 border-rose-500/20";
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

      {/* Self-Update Status */}
      <section class="v-card p-4 sm:p-5 space-y-4">
        <div class="flex flex-wrap items-center justify-between gap-3">
          <div class="flex flex-wrap items-center gap-2">
            <span class="i-ri-refresh-line text-base text-[var(--v-text-secondary)]" />
            <h2 class="text-sm font-semibold text-[var(--v-text)]">{t("update.title")}</h2>
            <Show when={props.update}>
              {(u) => (
                <>
                  <span class="px-2 py-0.5 rounded-full text-[11px] font-mono tabular-nums bg-[var(--v-subtle)] text-[var(--v-text-secondary)] border border-[var(--v-border)]">
                    {t("update.currentVersion", { version: u().current_version })}
                  </span>
                  <span
                    class={`px-2.5 py-0.5 rounded-full text-xs font-medium border ${stateBadgeStyle()}`}
                  >
                    {updateStateLabel(u().state)}
                  </span>
                  <span
                    class={`px-2 py-0.5 rounded-full text-[11px] font-medium border ${
                      u().pins_configured
                        ? "bg-emerald-500/10 text-emerald-700 dark:text-emerald-400 border-emerald-500/20"
                        : "bg-amber-500/10 text-amber-700 dark:text-amber-400 border-amber-500/20"
                    }`}
                  >
                    {u().pins_configured ? t("update.pinsConfigured") : t("update.noPinsFile")}
                  </span>
                </>
              )}
            </Show>
          </div>

          <div class="flex flex-wrap items-center gap-2">
            <button
              type="button"
              class="v-btn-primary"
              disabled={busy() || props.update?.state === "downloading"}
              onClick={() => void runAction(api.checkUpdate)}
            >
              <span class="i-ri-search-eye-line text-sm" />
              <span>{t("update.checkButton")}</span>
            </button>
            <button
              type="button"
              class="v-btn-success"
              disabled={
                busy() ||
                props.update?.state === "downloading" ||
                props.update?.state !== "update_available"
              }
              onClick={() => void runAction(api.applyUpdate)}
            >
              <span class="i-ri-download-cloud-2-line text-sm" />
              <span>{t("update.downloadInstall")}</span>
            </button>
            <button type="button" class="v-btn" disabled={busy()} onClick={props.onRefresh}>
              <span class="i-ri-refresh-line text-xs" />
              <span>{t("common.refresh")}</span>
            </button>
          </div>
        </div>

        <Show when={props.update?.last_error}>
          {(err) => (
            <div class="rounded-xl border border-rose-500/30 bg-rose-500/10 px-3.5 py-2.5 text-xs text-rose-700 dark:text-rose-300 flex items-center gap-2">
              <span class="i-ri-error-warning-line text-base shrink-0" />
              <span>{err()}</span>
            </div>
          )}
        </Show>

        <Show when={props.update?.state === "installed_restart_required"}>
          <div class="rounded-xl border border-emerald-500/30 bg-emerald-500/10 px-3.5 py-3 text-xs text-emerald-700 dark:text-emerald-300 flex items-center gap-2">
            <span class="i-ri-checkbox-circle-line text-base shrink-0" />
            <span>
              {t("update.installedBefore", {
                version: props.update?.available_version ?? "",
              })}
              <code class="font-mono font-semibold">dev-bridge</code>
              {t("update.installedAfter")}
            </span>
          </div>
        </Show>

        <Show
          when={
            props.update?.available_version &&
            props.update?.state !== "installed_restart_required"
          }
        >
          <div class="rounded-xl border border-sky-500/25 bg-sky-500/8 px-3.5 py-3 text-xs space-y-1">
            <div class="font-semibold text-[var(--v-text)]">
              {t("update.availableVersion", {
                version: props.update?.available_version ?? "",
              })}
              <Show when={props.update?.asset_size}>
                {(sz) => (
                  <span class="font-normal text-[var(--v-text-secondary)] tabular-nums">
                    {" "}
                    ({formatBytes(sz())})
                  </span>
                )}
              </Show>
            </div>
            <Show when={props.update?.asset_url}>
              {(url) => (
                <div class="font-mono text-[11px] text-[var(--v-text-muted)] break-all">
                  {url()}
                </div>
              )}
            </Show>
          </div>
        </Show>

        <Show when={props.update?.state === "downloading"}>
          <div class="space-y-2 pt-1">
            <div class="flex items-center justify-between text-xs text-[var(--v-text-secondary)]">
              <span>{t("update.downloadingProgress")}</span>
              <span class="tabular-nums font-mono text-[11px]">
                {formatBytes(props.update?.downloaded_bytes ?? 0)}
                {props.update?.total_bytes
                  ? ` / ${formatBytes(props.update.total_bytes)} (${progressPct()}%)`
                  : ""}
              </span>
            </div>
            <div class="h-2 rounded-full bg-[var(--v-subtle)] border border-[var(--v-border)] overflow-hidden">
              <div
                class="h-full bg-sky-500 transition-all duration-300"
                style={{ width: `${progressPct()}%` }}
              />
            </div>
          </div>
        </Show>
      </section>

      {/* Update Source & Trust Root */}
      <form class="v-card p-4 sm:p-5 space-y-4" onSubmit={saveConfig}>
        <div class="flex items-center gap-2">
          <span class="i-ri-shield-star-line text-base text-[var(--v-text-secondary)]" />
          <h3 class="text-sm font-semibold text-[var(--v-text)]">{t("update.sourceTitle")}</h3>
        </div>

        <label class="flex flex-col gap-1.5 text-xs text-[var(--v-text-secondary)]">
          <span>{t("update.manifestUrl")}</span>
          <input
            class="v-input font-mono text-xs"
            type="text"
            value={manifestUrl()}
            onInput={(e) => setManifestUrl(e.currentTarget.value)}
          />
        </label>

        <div class="grid grid-cols-1 md:grid-cols-2 gap-4">
          <label class="flex flex-col gap-1.5 text-xs text-[var(--v-text-secondary)]">
            <span>{t("update.pinsFilePath")}</span>
            <input
              class="v-input font-mono text-xs"
              type="text"
              value={pinsFile()}
              onInput={(e) => setPinsFile(e.currentTarget.value)}
              placeholder="./sigilup-pins.json"
            />
          </label>
          <label class="flex flex-col gap-1.5 text-xs text-[var(--v-text-secondary)]">
            <span>{t("update.epochFilePath")}</span>
            <input
              class="v-input font-mono text-xs"
              type="text"
              value={epochFile()}
              onInput={(e) => setEpochFile(e.currentTarget.value)}
              placeholder="./epoch.json"
            />
          </label>
        </div>

        <label class="flex flex-col gap-1.5 text-xs text-[var(--v-text-secondary)]">
          <span>{t("update.allowedPrefixes")}</span>
          <textarea
            class="v-input font-mono text-xs min-h-24 resize-y"
            value={prefixes()}
            onInput={(e) => setPrefixes(e.currentTarget.value)}
          />
        </label>

        <div class="flex items-center justify-end pt-2 border-t border-[var(--v-border)]">
          <button class="v-btn-primary" type="submit" disabled={busy()}>
            <span class="i-ri-save-line text-sm" />
            <span>{t("update.saveSettings")}</span>
          </button>
        </div>
      </form>
    </div>
  );
}
