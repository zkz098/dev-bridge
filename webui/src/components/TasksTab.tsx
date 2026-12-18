import { For, Show, createSignal } from "solid-js";
import { api, type TaskSnapshot } from "../api";
import { t, taskStatusLabel } from "../i18n";

interface Props {
  tasks: TaskSnapshot[];
  onRefresh: () => void;
}

export function TasksTab(props: Props) {
  const [busyId, setBusyId] = createSignal<string | null>(null);
  const [copiedKey, setCopiedKey] = createSignal<string | null>(null);
  const [error, setError] = createSignal<string | null>(null);

  const copyText = async (key: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedKey(key);
      window.setTimeout(() => {
        if (copiedKey() === key) setCopiedKey(null);
      }, 1500);
    } catch {
      // Clipboard API may be unavailable on non-HTTPS origins.
    }
  };

  const kill = async (id: string) => {
    setBusyId(id);
    setError(null);
    try {
      await api.killTask(id);
      props.onRefresh();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyId(null);
    }
  };

  const statusBadgeClass = (status: TaskSnapshot["status"]) => {
    if (status === "running") {
      return "bg-amber-500/12 text-amber-700 dark:text-amber-300 border-amber-500/25";
    }
    if (status === "completed") {
      return "bg-emerald-500/10 text-emerald-700 dark:text-emerald-400 border-emerald-500/25";
    }
    return "bg-rose-500/10 text-rose-700 dark:text-rose-400 border-rose-500/25";
  };

  return (
    <div class="space-y-5 animate-view-enter">
      <section class="v-card p-4 sm:p-5 space-y-4">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <div class="flex items-center gap-2">
            <span class="i-ri-terminal-box-line text-base text-[var(--v-text-secondary)]" />
            <h2 class="text-sm font-semibold text-[var(--v-text)]">{t("tasks.title")}</h2>
            <span class="px-2 py-0.5 rounded-full text-[11px] font-medium tabular-nums bg-[var(--v-subtle)] text-[var(--v-text-secondary)] border border-[var(--v-border)]">
              {props.tasks.length}
            </span>
          </div>
          <button type="button" class="v-btn" onClick={props.onRefresh}>
            <span class="i-ri-refresh-line text-xs" />
            <span>{t("common.refresh")}</span>
          </button>
        </div>

        <Show when={error()}>
          {(err) => (
            <div class="rounded-xl border border-rose-500/30 bg-rose-500/10 px-3.5 py-2.5 text-xs text-rose-700 dark:text-rose-300 flex items-center gap-2">
              <span class="i-ri-error-warning-line text-base shrink-0" />
              <span>{err()}</span>
            </div>
          )}
        </Show>

        <Show
          when={props.tasks.length > 0}
          fallback={
            <div class="py-10 px-4 text-center rounded-xl border border-dashed border-[var(--v-border)] bg-[var(--v-subtle)]/50">
              <div class="w-10 h-10 rounded-full bg-[var(--v-subtle)] text-[var(--v-text-muted)] flex items-center justify-center mx-auto mb-2.5 border border-[var(--v-border)]">
                <span class="i-ri-terminal-box-line text-xl" />
              </div>
              <p class="text-sm font-medium text-[var(--v-text)]">{t("tasks.emptyTitle")}</p>
              <p class="text-xs text-[var(--v-text-muted)] mt-1">{t("tasks.emptyDesc")}</p>
            </div>
          }
        >
          <div class="space-y-3.5">
            <For each={props.tasks}>
              {(task) => (
                <div class="v-card-elevated p-4 space-y-2.5 animate-card-enter">
                  <div class="flex flex-wrap items-center justify-between gap-2">
                    <div class="flex flex-wrap items-center gap-2">
                      <span
                        class={`inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-full text-xs font-medium border ${statusBadgeClass(task.status)}`}
                      >
                        <Show when={task.status === "running"}>
                          <span class="relative flex h-1.5 w-1.5">
                            <span class="animate-pulse-ring absolute inline-flex h-full w-full rounded-full bg-amber-500" />
                            <span class="relative inline-flex rounded-full h-1.5 w-1.5 bg-amber-500" />
                          </span>
                        </Show>
                        <span>{taskStatusLabel(task.status)}</span>
                      </span>
                      <Show when={task.exit_code !== null}>
                        <span class="px-2 py-0.5 rounded-full text-[11px] font-mono tabular-nums bg-[var(--v-subtle)] text-[var(--v-text-secondary)] border border-[var(--v-border)]">
                          {t("tasks.exitCode", { code: task.exit_code! })}
                        </span>
                      </Show>
                      <Show when={task.truncated}>
                        <span class="px-2 py-0.5 rounded-full text-[11px] font-medium tabular-nums bg-amber-500/12 text-amber-700 dark:text-amber-300 border border-amber-500/25">
                          {t("tasks.truncatedTail", { bytes: task.dropped_bytes })}
                        </span>
                      </Show>
                      <code class="text-[11px] font-mono text-[var(--v-text-muted)]">
                        {task.task_id}
                      </code>
                    </div>

                    <Show when={task.status === "running"}>
                      <button
                        type="button"
                        class="v-btn-danger"
                        disabled={busyId() === task.task_id}
                        onClick={() => void kill(task.task_id)}
                      >
                        <span class="i-ri-stop-circle-line text-sm" />
                        <span>{t("tasks.killTask")}</span>
                      </button>
                    </Show>
                  </div>

                  <div class="relative group">
                    <pre class="rounded-lg border border-[var(--v-border)] bg-[var(--v-subtle)] pl-3 pr-20 py-2 text-xs font-mono text-[var(--v-text)] overflow-x-auto whitespace-pre-wrap break-words">
                      $ {task.command}
                    </pre>
                    <button
                      type="button"
                      class="v-btn h-6 px-2 text-[11px] absolute right-1.5 top-1.5"
                      onClick={() => void copyText(`${task.task_id}:cmd`, task.command)}
                    >
                      <span
                        class={
                          copiedKey() === `${task.task_id}:cmd`
                            ? "i-ri-check-line text-xs text-emerald-500"
                            : "i-ri-file-copy-line text-xs"
                        }
                      />
                      <span>
                        {copiedKey() === `${task.task_id}:cmd`
                          ? t("common.copied")
                          : t("common.copy")}
                      </span>
                    </button>
                  </div>

                  <Show when={task.stdout}>
                    <div class="space-y-1">
                      <div class="flex items-center justify-between">
                        <div class="text-[11px] font-medium uppercase tracking-wider text-[var(--v-text-muted)]">
                          stdout
                        </div>
                        <button
                          type="button"
                          class="v-btn h-6 px-2 text-[11px]"
                          onClick={() => void copyText(`${task.task_id}:stdout`, task.stdout)}
                        >
                          <span
                            class={
                              copiedKey() === `${task.task_id}:stdout`
                                ? "i-ri-check-line text-xs text-emerald-500"
                                : "i-ri-file-copy-line text-xs"
                            }
                          />
                          <span>
                            {copiedKey() === `${task.task_id}:stdout`
                              ? t("common.copied")
                              : t("common.copy")}
                          </span>
                        </button>
                      </div>
                      <pre class="rounded-lg border border-[var(--v-border)] bg-[var(--v-subtle)] px-3 py-2 text-xs font-mono text-[var(--v-text-secondary)] overflow-x-auto max-h-60 whitespace-pre-wrap break-words">
                        {task.stdout}
                      </pre>
                    </div>
                  </Show>

                  <Show when={task.stderr}>
                    <div class="space-y-1">
                      <div class="flex items-center justify-between">
                        <div class="text-[11px] font-medium uppercase tracking-wider text-rose-600 dark:text-rose-400">
                          stderr
                        </div>
                        <button
                          type="button"
                          class="v-btn h-6 px-2 text-[11px]"
                          onClick={() => void copyText(`${task.task_id}:stderr`, task.stderr)}
                        >
                          <span
                            class={
                              copiedKey() === `${task.task_id}:stderr`
                                ? "i-ri-check-line text-xs text-emerald-500"
                                : "i-ri-file-copy-line text-xs"
                            }
                          />
                          <span>
                            {copiedKey() === `${task.task_id}:stderr`
                              ? t("common.copied")
                              : t("common.copy")}
                          </span>
                        </button>
                      </div>
                      <pre class="rounded-lg border border-rose-500/25 bg-rose-500/8 px-3 py-2 text-xs font-mono text-rose-700 dark:text-rose-300 overflow-x-auto max-h-60 whitespace-pre-wrap break-words">
                        {task.stderr}
                      </pre>
                    </div>
                  </Show>
                </div>
              )}
            </For>
          </div>
        </Show>
      </section>
    </div>
  );
}
