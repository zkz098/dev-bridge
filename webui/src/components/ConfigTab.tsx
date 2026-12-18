import { Show, createEffect, createMemo, createSignal, onCleanup } from "solid-js";
import { api, type AppConfig, type ApprovalMode, type ShellIsolationMode } from "../api";
import { t } from "../i18n";

interface Props {
  config: AppConfig | null;
  configPath: string | null;
  onSaved: () => void;
}

const linesToArray = (raw: string) =>
  raw
    .split(/\r?\n/)
    .map((s) => s.trim())
    .filter((s) => s.length > 0);

const arrayToLines = (items: string[]) => items.join("\n");

export function ConfigTab(props: Props) {
  const [workspaces, setWorkspaces] = createSignal("");
  const [allowedHosts, setAllowedHosts] = createSignal("");
  const [mode, setMode] = createSignal<ApprovalMode>("shell_and_overwrite");
  const [readOnly, setReadOnly] = createSignal(false);
  const [timeoutSecs, setTimeoutSecs] = createSignal(60);
  const [shellAllow, setShellAllow] = createSignal("");
  const [shellDeny, setShellDeny] = createSignal("");
  const [denyGlobs, setDenyGlobs] = createSignal("");
  const [allowGlobs, setAllowGlobs] = createSignal("");
  const [isolation, setIsolation] = createSignal<ShellIsolationMode>("none");
  const [isolationFailClosed, setIsolationFailClosed] = createSignal(true);
  const [defaultWait, setDefaultWait] = createSignal(30);
  const [maxWait, setMaxWait] = createSignal(60);
  const [maxOutput, setMaxOutput] = createSignal(32768);
  const [maxTasks, setMaxTasks] = createSignal(64);
  const [maxRuntime, setMaxRuntime] = createSignal(600);
  const [completedTtl, setCompletedTtl] = createSignal(1800);
  const [scrubPrefixes, setScrubPrefixes] = createSignal("");
  const [saving, setSaving] = createSignal(false);
  const [banner, setBanner] = createSignal<{ kind: "success" | "error"; text: string } | null>(null);

  const syncFromConfig = (cfg: AppConfig) => {
    setWorkspaces(arrayToLines(cfg.workspaces));
    setAllowedHosts(arrayToLines(cfg.allowed_hosts));
    setMode(cfg.approval.mode);
    setReadOnly(cfg.approval.read_only);
    setTimeoutSecs(cfg.approval.timeout_secs);
    setShellAllow(arrayToLines(cfg.approval.shell_allow_prefixes));
    setShellDeny(arrayToLines(cfg.approval.shell_deny_prefixes));
    setDenyGlobs(arrayToLines(cfg.sandbox.deny_globs));
    setAllowGlobs(arrayToLines(cfg.sandbox.allow_globs));
    setIsolation(cfg.shell.isolation);
    setIsolationFailClosed(cfg.shell.isolation_fail_closed);
    setDefaultWait(cfg.shell.default_wait_secs);
    setMaxWait(cfg.shell.max_wait_secs);
    setMaxOutput(cfg.shell.default_max_output_bytes);
    setMaxTasks(cfg.shell.max_tasks);
    setMaxRuntime(cfg.shell.max_runtime_secs);
    setCompletedTtl(cfg.shell.completed_task_ttl_secs);
    setScrubPrefixes(arrayToLines(cfg.shell.scrub_env_prefixes));
  };

  const isDirty = createMemo(() => {
    const cfg = props.config;
    if (!cfg) return false;
    return (
      workspaces() !== arrayToLines(cfg.workspaces) ||
      allowedHosts() !== arrayToLines(cfg.allowed_hosts) ||
      mode() !== cfg.approval.mode ||
      readOnly() !== cfg.approval.read_only ||
      Number(timeoutSecs()) !== cfg.approval.timeout_secs ||
      shellAllow() !== arrayToLines(cfg.approval.shell_allow_prefixes) ||
      shellDeny() !== arrayToLines(cfg.approval.shell_deny_prefixes) ||
      denyGlobs() !== arrayToLines(cfg.sandbox.deny_globs) ||
      allowGlobs() !== arrayToLines(cfg.sandbox.allow_globs) ||
      isolation() !== cfg.shell.isolation ||
      isolationFailClosed() !== cfg.shell.isolation_fail_closed ||
      Number(defaultWait()) !== cfg.shell.default_wait_secs ||
      Number(maxWait()) !== cfg.shell.max_wait_secs ||
      Number(maxOutput()) !== cfg.shell.default_max_output_bytes ||
      Number(maxTasks()) !== cfg.shell.max_tasks ||
      Number(maxRuntime()) !== cfg.shell.max_runtime_secs ||
      Number(completedTtl()) !== cfg.shell.completed_task_ttl_secs ||
      scrubPrefixes() !== arrayToLines(cfg.shell.scrub_env_prefixes)
    );
  });

  let initialized = false;
  createEffect(() => {
    const cfg = props.config;
    if (!cfg) return;
    if (!initialized || !isDirty()) {
      syncFromConfig(cfg);
      initialized = true;
    }
  });

  createEffect(() => {
    if (!isDirty()) return;
    const onBeforeUnload = (e: BeforeUnloadEvent) => {
      e.preventDefault();
      e.returnValue = "";
    };
    window.addEventListener("beforeunload", onBeforeUnload);
    onCleanup(() => window.removeEventListener("beforeunload", onBeforeUnload));
  });

  const save = async (e: Event) => {
    e.preventDefault();
    setSaving(true);
    setBanner(null);
    try {
      const existing = props.config;
      const resp = await api.updateConfig({
        workspaces: linesToArray(workspaces()),
        allowed_hosts: linesToArray(allowedHosts()),
        approval: {
          mode: mode(),
          read_only: readOnly(),
          timeout_secs: Number(timeoutSecs()),
          shell_allow_prefixes: linesToArray(shellAllow()),
          shell_deny_prefixes: linesToArray(shellDeny()),
          shell_rules: existing?.approval.shell_rules ?? [],
          allow_shell_metachars_auto_approve:
            existing?.approval.allow_shell_metachars_auto_approve ?? false,
        },
        sandbox: {
          deny_globs: linesToArray(denyGlobs()),
          allow_globs: linesToArray(allowGlobs()),
        },
        shell: {
          default_wait_secs: Number(defaultWait()),
          max_wait_secs: Number(maxWait()),
          default_max_output_bytes: Number(maxOutput()),
          max_tasks: Number(maxTasks()),
          max_runtime_secs: Number(maxRuntime()),
          completed_task_ttl_secs: Number(completedTtl()),
          scrub_env_prefixes: linesToArray(scrubPrefixes()),
          isolation: isolation(),
          isolation_fail_closed: isolationFailClosed(),
          sandbox_ro_paths: existing?.shell.sandbox_ro_paths ?? [],
          sandbox_rw_paths: existing?.shell.sandbox_rw_paths ?? [],
          bwrap_bin: existing?.shell.bwrap_bin ?? "bwrap",
          bwrap_unshare_net: existing?.shell.bwrap_unshare_net ?? false,
        },
      });
      setBanner({ kind: "success", text: resp.message });
      props.onSaved();
    } catch (err) {
      setBanner({ kind: "error", text: err instanceof Error ? err.message : String(err) });
    } finally {
      setSaving(false);
    }
  };

  return (
    <form onSubmit={save} class="space-y-5 animate-view-enter">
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

      {/* Runtime & Security */}
      <section class="v-card p-4 sm:p-5 space-y-4">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <div class="flex items-center gap-2">
            <span class="i-ri-folder-shield-2-line text-base text-[var(--v-text-secondary)]" />
            <h2 class="text-sm font-semibold text-[var(--v-text)]">
              {t("config.sectionRuntime")}
            </h2>
          </div>
          <span class="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-[11px] font-mono bg-[var(--v-subtle)] text-[var(--v-text-muted)] border border-[var(--v-border)] max-w-full truncate">
            <span class="i-ri-file-code-line text-xs shrink-0" />
            <span class="truncate">
              {props.configPath
                ? t("config.persistsTo", { path: props.configPath })
                : t("config.inMemoryOnly")}
            </span>
          </span>
        </div>

        <div class="grid grid-cols-1 md:grid-cols-2 gap-4">
          <label class="flex flex-col gap-1.5 text-xs text-[var(--v-text-secondary)]">
            <span>{t("config.workspaces")}</span>
            <textarea
              class="v-input font-mono text-xs min-h-24 resize-y"
              value={workspaces()}
              onInput={(e) => setWorkspaces(e.currentTarget.value)}
            />
          </label>
          <label class="flex flex-col gap-1.5 text-xs text-[var(--v-text-secondary)]">
            <span>{t("config.allowedHosts")}</span>
            <textarea
              class="v-input font-mono text-xs min-h-24 resize-y"
              value={allowedHosts()}
              onInput={(e) => setAllowedHosts(e.currentTarget.value)}
            />
          </label>
        </div>
      </section>

      {/* Approval Policy */}
      <section class="v-card p-4 sm:p-5 space-y-4">
        <div class="flex items-center gap-2">
          <span class="i-ri-shield-keyhole-line text-base text-[var(--v-text-secondary)]" />
          <h3 class="text-sm font-semibold text-[var(--v-text)]">
            {t("config.sectionApproval")}
          </h3>
        </div>

        <div class="grid grid-cols-1 md:grid-cols-2 gap-4">
          <label class="flex flex-col gap-1.5 text-xs text-[var(--v-text-secondary)]">
            <span>{t("config.policyTier")}</span>
            <select
              class="v-input text-xs"
              value={mode()}
              onChange={(e) => setMode(e.currentTarget.value as ApprovalMode)}
            >
              <option value="auto_approve">{t("config.modeAutoApprove")}</option>
              <option value="shell_and_overwrite">{t("config.modeShellAndOverwrite")}</option>
              <option value="all_mutations">{t("config.modeAllMutations")}</option>
            </select>
          </label>
          <label class="flex flex-col gap-1.5 text-xs text-[var(--v-text-secondary)]">
            <span>{t("config.approvalTimeout")}</span>
            <input
              class="v-input text-xs tabular-nums"
              type="number"
              min="5"
              max="90"
              value={timeoutSecs()}
              onInput={(e) => setTimeoutSecs(Number(e.currentTarget.value))}
            />
          </label>
        </div>

        <label class="flex items-center gap-2.5 px-3 py-2.5 rounded-lg border border-[var(--v-border)] bg-[var(--v-subtle)]/60 cursor-pointer text-xs text-[var(--v-text)]">
          <input
            type="checkbox"
            class="rounded border-[var(--v-border)] accent-rose-600 w-4 h-4 cursor-pointer"
            checked={readOnly()}
            onChange={(e) => setReadOnly(e.currentTarget.checked)}
          />
          <span>{t("config.readOnlyLock")}</span>
        </label>

        <div class="grid grid-cols-1 md:grid-cols-2 gap-4">
          <label class="flex flex-col gap-1.5 text-xs text-[var(--v-text-secondary)]">
            <span>{t("config.shellAllowPrefixes")}</span>
            <textarea
              class="v-input font-mono text-xs min-h-24 resize-y"
              value={shellAllow()}
              onInput={(e) => setShellAllow(e.currentTarget.value)}
            />
          </label>
          <label class="flex flex-col gap-1.5 text-xs text-[var(--v-text-secondary)]">
            <span>{t("config.shellDenyPrefixes")}</span>
            <textarea
              class="v-input font-mono text-xs min-h-24 resize-y"
              value={shellDeny()}
              onInput={(e) => setShellDeny(e.currentTarget.value)}
            />
          </label>
        </div>
      </section>

      {/* Shell Execution & Env Scrubbing */}
      <section class="v-card p-4 sm:p-5 space-y-4">
        <div class="flex items-center gap-2">
          <span class="i-ri-terminal-line text-base text-[var(--v-text-secondary)]" />
          <h3 class="text-sm font-semibold text-[var(--v-text)]">
            {t("config.sectionShell")}
          </h3>
        </div>

        <div class="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-4">
          <label class="flex flex-col gap-1.5 text-xs text-[var(--v-text-secondary)]">
            <span>{t("config.defaultSyncWait")}</span>
            <input
              class="v-input text-xs tabular-nums"
              type="number"
              min="1"
              max="60"
              value={defaultWait()}
              onInput={(e) => setDefaultWait(Number(e.currentTarget.value))}
            />
          </label>
          <label class="flex flex-col gap-1.5 text-xs text-[var(--v-text-secondary)]">
            <span>{t("config.maxSyncWait")}</span>
            <input
              class="v-input text-xs tabular-nums"
              type="number"
              min="1"
              max="90"
              value={maxWait()}
              onInput={(e) => setMaxWait(Number(e.currentTarget.value))}
            />
          </label>
          <label class="flex flex-col gap-1.5 text-xs text-[var(--v-text-secondary)]">
            <span>{t("config.maxOutputBytes")}</span>
            <input
              class="v-input text-xs tabular-nums"
              type="number"
              min="1024"
              max="524288"
              value={maxOutput()}
              onInput={(e) => setMaxOutput(Number(e.currentTarget.value))}
            />
          </label>
          <label class="flex flex-col gap-1.5 text-xs text-[var(--v-text-secondary)]">
            <span>{t("config.maxTrackedTasks")}</span>
            <input
              class="v-input text-xs tabular-nums"
              type="number"
              min="1"
              max="512"
              value={maxTasks()}
              onInput={(e) => setMaxTasks(Number(e.currentTarget.value))}
            />
          </label>
          <label class="flex flex-col gap-1.5 text-xs text-[var(--v-text-secondary)]">
            <span>{t("config.maxTaskRuntime")}</span>
            <input
              class="v-input text-xs tabular-nums"
              type="number"
              min="0"
              max="86400"
              value={maxRuntime()}
              onInput={(e) => setMaxRuntime(Number(e.currentTarget.value))}
            />
          </label>
          <label class="flex flex-col gap-1.5 text-xs text-[var(--v-text-secondary)]">
            <span>{t("config.completedTaskTtl")}</span>
            <input
              class="v-input text-xs tabular-nums"
              type="number"
              min="0"
              max="86400"
              value={completedTtl()}
              onInput={(e) => setCompletedTtl(Number(e.currentTarget.value))}
            />
          </label>
        </div>

        <label class="flex flex-col gap-1.5 text-xs text-[var(--v-text-secondary)]">
          <span>{t("config.scrubEnvPrefixes")}</span>
          <textarea
            class="v-input font-mono text-xs min-h-20 resize-y"
            value={scrubPrefixes()}
            onInput={(e) => setScrubPrefixes(e.currentTarget.value)}
          />
        </label>

        <div class="grid grid-cols-1 md:grid-cols-2 gap-4 items-end">
          <label class="flex flex-col gap-1.5 text-xs text-[var(--v-text-secondary)]">
            <span>{t("config.isolationBackend")}</span>
            <select
              class="v-input text-xs"
              value={isolation()}
              onChange={(e) => setIsolation(e.currentTarget.value as ShellIsolationMode)}
            >
              <option value="none">{t("config.isolationNone")}</option>
              <option value="landlock">{t("config.isolationLandlock")}</option>
              <option value="bwrap">{t("config.isolationBwrap")}</option>
            </select>
          </label>
          <label class="flex items-center gap-2.5 px-3 py-2.5 rounded-lg border border-[var(--v-border)] bg-[var(--v-subtle)]/60 cursor-pointer text-xs text-[var(--v-text)]">
            <input
              type="checkbox"
              class="rounded border-[var(--v-border)] accent-sky-600 w-4 h-4 cursor-pointer"
              checked={isolationFailClosed()}
              onChange={(e) => setIsolationFailClosed(e.currentTarget.checked)}
            />
            <span>{t("config.isolationFailClosed")}</span>
          </label>
        </div>
      </section>

      {/* Sensitive Path Protection */}
      <section class="v-card p-4 sm:p-5 space-y-4">
        <div class="flex items-center gap-2">
          <span class="i-ri-file-lock-line text-base text-[var(--v-text-secondary)]" />
          <h3 class="text-sm font-semibold text-[var(--v-text)]">
            {t("config.sectionSandbox")}
          </h3>
        </div>

        <div class="grid grid-cols-1 md:grid-cols-2 gap-4">
          <label class="flex flex-col gap-1.5 text-xs text-[var(--v-text-secondary)]">
            <span>{t("config.denyGlobs")}</span>
            <textarea
              class="v-input font-mono text-xs min-h-24 resize-y"
              value={denyGlobs()}
              onInput={(e) => setDenyGlobs(e.currentTarget.value)}
            />
          </label>
          <label class="flex flex-col gap-1.5 text-xs text-[var(--v-text-secondary)]">
            <span>{t("config.allowGlobs")}</span>
            <textarea
              class="v-input font-mono text-xs min-h-24 resize-y"
              value={allowGlobs()}
              onInput={(e) => setAllowGlobs(e.currentTarget.value)}
            />
          </label>
        </div>

        <div class="flex flex-wrap items-center justify-between gap-2 pt-2 border-t border-[var(--v-border)]">
          <div>
            <Show when={isDirty()}>
              <span class="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full text-[11px] font-medium bg-amber-500/12 text-amber-700 dark:text-amber-300 border border-amber-500/25">
                <span class="w-1.5 h-1.5 rounded-full bg-amber-500" />
                <span>{t("config.unsavedChanges")}</span>
              </span>
            </Show>
          </div>
          <div class="flex items-center gap-2">
            <Show when={isDirty() && props.config}>
              {(cfg) => (
                <button
                  type="button"
                  class="v-btn"
                  disabled={saving()}
                  onClick={() => syncFromConfig(cfg())}
                >
                  <span class="i-ri-arrow-go-back-line text-xs" />
                  <span>{t("config.resetChanges")}</span>
                </button>
              )}
            </Show>
            <button class="v-btn-primary" type="submit" disabled={saving()}>
              <span class="i-ri-check-line text-sm" />
              <span>{saving() ? t("config.applying") : t("config.applyHotReload")}</span>
            </button>
          </div>
        </div>
      </section>
    </form>
  );
}
