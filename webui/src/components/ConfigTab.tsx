import { Show, createEffect, createSignal } from "solid-js";
import { api, type AppConfig, type ApprovalMode, type ShellIsolationMode } from "../api";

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

  createEffect(() => {
    const cfg = props.config;
    if (!cfg) return;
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
    <form onSubmit={save}>
      <Show when={banner()}>
        {(b) => <div class={`banner ${b().kind}`}>{b().text}</div>}
      </Show>

      <div class="card">
        <div class="between" style="margin-bottom: 10px;">
          <h2>Runtime & Security Configuration</h2>
          <span class="muted">
            {props.configPath ? `Persists to ${props.configPath}` : "In-memory only (no --config passed)"}
          </span>
        </div>

        <div class="grid-2">
          <label class="field">
            Workspace Root Directories (one per line)
            <textarea
              class="mono"
              value={workspaces()}
              onInput={(e) => setWorkspaces(e.currentTarget.value)}
            />
          </label>
          <label class="field">
            Allowed HTTP Host Headers (one per line)
            <textarea
              class="mono"
              value={allowedHosts()}
              onInput={(e) => setAllowedHosts(e.currentTarget.value)}
            />
          </label>
        </div>
      </div>

      <div class="card">
        <h3>Approval Policy</h3>
        <div class="grid-2">
          <label class="field">
            Policy Tier
            <select value={mode()} onChange={(e) => setMode(e.currentTarget.value as ApprovalMode)}>
              <option value="auto_approve">auto_approve (approve all sandboxed ops)</option>
              <option value="shell_and_overwrite">shell_and_overwrite (prompt on shell & overwrite)</option>
              <option value="all_mutations">all_mutations (prompt on write, edit, and shell)</option>
            </select>
          </label>
          <label class="field">
            Approval Wait Timeout (seconds, 5–90)
            <input
              type="number"
              min="5"
              max="90"
              value={timeoutSecs()}
              onInput={(e) => setTimeoutSecs(Number(e.currentTarget.value))}
            />
          </label>
        </div>

        <label class="row" style="margin-bottom: 12px; cursor: pointer;">
          <input
            type="checkbox"
            checked={readOnly()}
            onChange={(e) => setReadOnly(e.currentTarget.checked)}
          />
          <span>Read-only emergency lock (blocks all writes, edits, and shell execution)</span>
        </label>

        <div class="grid-2">
          <label class="field">
            Shell Auto-Allow Prefixes (one per line)
            <textarea
              class="mono"
              value={shellAllow()}
              onInput={(e) => setShellAllow(e.currentTarget.value)}
            />
          </label>
          <label class="field">
            Shell Deny Prefixes / Phrases (one per line)
            <textarea
              class="mono"
              value={shellDeny()}
              onInput={(e) => setShellDeny(e.currentTarget.value)}
            />
          </label>
        </div>
      </div>

      <div class="card">
        <h3>Shell Execution & Env Scrubbing</h3>
        <div class="grid-2">
          <label class="field">
            Default Sync Wait (secs)
            <input
              type="number"
              min="1"
              max="60"
              value={defaultWait()}
              onInput={(e) => setDefaultWait(Number(e.currentTarget.value))}
            />
          </label>
          <label class="field">
            Max Sync Wait (secs)
            <input
              type="number"
              min="1"
              max="90"
              value={maxWait()}
              onInput={(e) => setMaxWait(Number(e.currentTarget.value))}
            />
          </label>
          <label class="field">
            Max Output Bytes per Stream
            <input
              type="number"
              min="1024"
              max="524288"
              value={maxOutput()}
              onInput={(e) => setMaxOutput(Number(e.currentTarget.value))}
            />
          </label>
          <label class="field">
            Max Tracked Tasks
            <input
              type="number"
              min="1"
              max="512"
              value={maxTasks()}
              onInput={(e) => setMaxTasks(Number(e.currentTarget.value))}
            />
          </label>
          <label class="field">
            Max Task Runtime (secs, 0 = unlimited)
            <input
              type="number"
              min="0"
              max="86400"
              value={maxRuntime()}
              onInput={(e) => setMaxRuntime(Number(e.currentTarget.value))}
            />
          </label>
          <label class="field">
            Completed Task TTL (secs, 0 = disabled)
            <input
              type="number"
              min="0"
              max="86400"
              value={completedTtl()}
              onInput={(e) => setCompletedTtl(Number(e.currentTarget.value))}
            />
          </label>
        </div>

        <label class="field">
          Scrubbed Env Var Prefixes (one per line)
          <textarea
            class="mono"
            value={scrubPrefixes()}
            onInput={(e) => setScrubPrefixes(e.currentTarget.value)}
          />
        </label>

        <div class="grid-2">
          <label class="field">
            Shell OS Isolation Backend
            <select
              value={isolation()}
              onChange={(e) => setIsolation(e.currentTarget.value as ShellIsolationMode)}
            >
              <option value="none">none (standard sh -c)</option>
              <option value="landlock">landlock (Linux kernel LSM)</option>
              <option value="bwrap">bwrap (bubblewrap namespaces)</option>
            </select>
          </label>
          <label class="row" style="align-self: end; margin-bottom: 12px; cursor: pointer;">
            <input
              type="checkbox"
              checked={isolationFailClosed()}
              onChange={(e) => setIsolationFailClosed(e.currentTarget.checked)}
            />
            <span>Fail closed if isolation cannot be enforced</span>
          </label>
        </div>
      </div>

      <div class="card">
        <h3>Sensitive Path Protection (Sandbox Globs)</h3>
        <div class="grid-2">
          <label class="field">
            Deny Globs (one per line)
            <textarea
              class="mono"
              value={denyGlobs()}
              onInput={(e) => setDenyGlobs(e.currentTarget.value)}
            />
          </label>
          <label class="field">
            Allow Exemptions (one per line)
            <textarea
              class="mono"
              value={allowGlobs()}
              onInput={(e) => setAllowGlobs(e.currentTarget.value)}
            />
          </label>
        </div>

        <div class="row">
          <button class="btn primary" type="submit" disabled={saving()}>
            {saving() ? "Applying..." : "Apply & Hot-Reload"}
          </button>
        </div>
      </div>
    </form>
  );
}
