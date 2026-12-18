import { For, Show, createMemo, createSignal } from "solid-js";
import { api, type AuditEntry } from "../api";
import { formatTime, t } from "../i18n";

interface Props {
  entries: AuditEntry[];
  onRefresh: () => void;
}

export function AuditTab(props: Props) {
  const [filter, setFilter] = createSignal("");
  const [busyId, setBusyId] = createSignal<string | null>(null);
  const [banner, setBanner] = createSignal<{ kind: "success" | "error"; text: string } | null>(null);

  const filtered = createMemo(() => {
    const q = filter().trim().toLowerCase();
    if (!q) return props.entries;
    return props.entries.filter(
      (e) =>
        e.tool.toLowerCase().includes(q) ||
        e.actor.toLowerCase().includes(q) ||
        e.summary.toLowerCase().includes(q) ||
        e.outcome.toLowerCase().includes(q),
    );
  });

  const handleRollback = async (entry: AuditEntry) => {
    if (!entry.rollback_id) return;
    if (
      !window.confirm(
        t("audit.confirmRollback", { tool: entry.tool, summary: entry.summary }),
      )
    ) {
      return;
    }
    setBusyId(entry.rollback_id);
    setBanner(null);
    try {
      const res = await api.rollbackAudit(entry.rollback_id);
      setBanner({
        kind: "success",
        text: t("audit.rollbackSuccess", {
          tool: res.tool,
          restored: res.restored.length,
          removed: res.removed.length,
        }),
      });
      props.onRefresh();
    } catch (err) {
      setBanner({ kind: "error", text: err instanceof Error ? err.message : String(err) });
    } finally {
      setBusyId(null);
    }
  };

  const exportAudit = () => {
    const payload = JSON.stringify(filtered(), null, 2);
    const blob = new Blob([payload], { type: "application/json;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `dev-bridge-audit-${new Date().toISOString().replace(/[:.]/g, "-")}.json`;
    a.click();
    URL.revokeObjectURL(url);
  };

  return (
    <div class="space-y-5 animate-view-enter">
      <section class="v-card p-4 sm:p-5 space-y-4">
        <div class="flex flex-wrap items-center justify-between gap-3">
          <div class="flex items-center gap-2">
            <span class="i-ri-history-line text-base text-[var(--v-text-secondary)]" />
            <h2 class="text-sm font-semibold text-[var(--v-text)]">{t("audit.title")}</h2>
            <span class="px-2 py-0.5 rounded-full text-[11px] font-medium tabular-nums bg-[var(--v-subtle)] text-[var(--v-text-secondary)] border border-[var(--v-border)]">
              {filtered().length}
            </span>
          </div>

          <div class="flex flex-wrap items-center gap-2 w-full sm:w-auto">
            <div class="relative flex-1 sm:w-64">
              <span class="i-ri-search-line text-xs text-[var(--v-text-muted)] absolute left-2.5 top-1/2 -translate-y-1/2 pointer-events-none" />
              <input
                type="text"
                class="v-input pl-8 pr-7 h-8 text-xs"
                value={filter()}
                onInput={(e) => setFilter(e.currentTarget.value)}
                placeholder={t("audit.filterPlaceholder")}
              />
              <Show when={filter().length > 0}>
                <button
                  type="button"
                  aria-label={t("common.clear")}
                  onClick={() => setFilter("")}
                  class="absolute right-2 top-1/2 -translate-y-1/2 text-[var(--v-text-muted)] hover:text-[var(--v-text)] bg-transparent border-0 cursor-pointer p-0 flex items-center"
                >
                  <span class="i-ri-close-circle-line text-sm" />
                </button>
              </Show>
            </div>
            <button
              type="button"
              class="v-btn"
              disabled={filtered().length === 0}
              onClick={exportAudit}
            >
              <span class="i-ri-download-2-line text-xs" />
              <span>{t("common.export")}</span>
            </button>
            <button type="button" class="v-btn" onClick={props.onRefresh}>
              <span class="i-ri-refresh-line text-xs" />
              <span>{t("common.refresh")}</span>
            </button>
          </div>
        </div>

        <Show when={banner()}>
          {(b) => (
            <div
              class={`animate-toast-in rounded-xl border px-3.5 py-2.5 text-xs flex items-center justify-between gap-2 ${
                b().kind === "success"
                  ? "border-emerald-500/30 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300"
                  : "border-rose-500/30 bg-rose-500/10 text-rose-700 dark:text-rose-300"
              }`}
            >
              <span>{b().text}</span>
              <button
                type="button"
                aria-label={t("common.close")}
                onClick={() => setBanner(null)}
                class="opacity-70 hover:opacity-100 bg-transparent border-0 cursor-pointer"
              >
                <span class="i-ri-close-line text-sm" />
              </button>
            </div>
          )}
        </Show>

        <Show
          when={filtered().length > 0}
          fallback={
            <p class="text-xs text-[var(--v-text-muted)] py-6 text-center">
              {t("audit.empty")}
            </p>
          }
        >
          <div class="overflow-x-auto rounded-xl border border-[var(--v-border)]">
            <table class="w-full border-collapse text-xs">
              <thead>
                <tr class="bg-[var(--v-subtle)] text-[var(--v-text-muted)] border-b border-[var(--v-border)]">
                  <th class="text-left font-medium px-3 py-2.5 whitespace-nowrap">
                    {t("audit.colTime")}
                  </th>
                  <th class="text-left font-medium px-3 py-2.5 whitespace-nowrap">
                    {t("audit.colActor")}
                  </th>
                  <th class="text-left font-medium px-3 py-2.5 whitespace-nowrap">
                    {t("audit.colTool")}
                  </th>
                  <th class="text-left font-medium px-3 py-2.5">{t("audit.colSummary")}</th>
                  <th class="text-left font-medium px-3 py-2.5 whitespace-nowrap">
                    {t("audit.colOutcome")}
                  </th>
                  <th class="text-left font-medium px-3 py-2.5 whitespace-nowrap">
                    {t("audit.colDuration")}
                  </th>
                  <th class="text-right font-medium px-3 py-2.5 whitespace-nowrap">
                    {t("audit.colAction")}
                  </th>
                </tr>
              </thead>
              <tbody class="divide-y divide-[var(--v-border)]">
                <For each={filtered()}>
                  {(entry) => (
                    <tr class="hover:bg-[var(--v-subtle)]/60 transition-colors">
                      <td class="px-3 py-2.5 text-[var(--v-text-muted)] tabular-nums whitespace-nowrap">
                        {formatTime(entry.timestamp)}
                      </td>
                      <td class="px-3 py-2.5 font-mono text-[11px] text-[var(--v-text-secondary)] whitespace-nowrap">
                        {entry.actor}
                      </td>
                      <td class="px-3 py-2.5 font-mono text-[11px] font-medium text-[var(--v-text)] whitespace-nowrap">
                        {entry.tool}
                      </td>
                      <td class="px-3 py-2.5 font-mono text-[11px] text-[var(--v-text-secondary)] max-w-md break-words">
                        {entry.summary}
                      </td>
                      <td class="px-3 py-2.5 whitespace-nowrap">
                        <span
                          class={`inline-flex items-center px-2 py-0.5 rounded-full text-[11px] font-medium border ${
                            entry.outcome === "ok"
                              ? "bg-emerald-500/10 text-emerald-700 dark:text-emerald-400 border-emerald-500/20"
                              : "bg-rose-500/10 text-rose-700 dark:text-rose-400 border-rose-500/20"
                          }`}
                        >
                          {entry.outcome}
                        </span>
                      </td>
                      <td class="px-3 py-2.5 text-[var(--v-text-muted)] tabular-nums whitespace-nowrap">
                        {entry.duration_ms}ms
                      </td>
                      <td class="px-3 py-2.5 text-right whitespace-nowrap">
                        <Show when={entry.rollback_id}>
                          {(rbId) => (
                            <Show
                              when={!entry.rolled_back}
                              fallback={
                                <span class="px-2 py-0.5 rounded-full text-[11px] bg-[var(--v-subtle)] text-[var(--v-text-muted)] border border-[var(--v-border)]">
                                  {t("audit.rolledBack")}
                                </span>
                              }
                            >
                              <button
                                type="button"
                                class="v-btn h-7 px-2.5 text-[11px]"
                                disabled={busyId() === rbId()}
                                onClick={() => void handleRollback(entry)}
                              >
                                <span class="i-ri-arrow-go-back-line text-xs" />
                                <span>
                                  {busyId() === rbId()
                                    ? t("audit.rollingBack")
                                    : t("audit.rollback")}
                                </span>
                              </button>
                            </Show>
                          )}
                        </Show>
                      </td>
                    </tr>
                  )}
                </For>
              </tbody>
            </table>
          </div>
        </Show>
      </section>
    </div>
  );
}
