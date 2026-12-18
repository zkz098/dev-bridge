import { For, Show, createMemo, createSignal } from "solid-js";
import type { LogEntry } from "../api";
import { formatTime, t } from "../i18n";

interface Props {
  entries: LogEntry[];
  level: string;
  onLevelChange: (level: string) => void;
  onRefresh: () => void;
}

const levelBadgeClass = (level: string) => {
  const upper = level.toUpperCase();
  if (upper === "ERROR") {
    return "bg-rose-500/10 text-rose-700 dark:text-rose-400 border-rose-500/20";
  }
  if (upper === "WARN") {
    return "bg-amber-500/12 text-amber-700 dark:text-amber-300 border-amber-500/25";
  }
  if (upper === "INFO") {
    return "bg-emerald-500/10 text-emerald-700 dark:text-emerald-400 border-emerald-500/20";
  }
  return "bg-sky-500/10 text-sky-700 dark:text-sky-400 border-sky-500/20";
};

export function LogsTab(props: Props) {
  const [filter, setFilter] = createSignal("");

  const filtered = createMemo(() => {
    const q = filter().trim().toLowerCase();
    if (!q) return props.entries;
    return props.entries.filter(
      (e) =>
        e.level.toLowerCase().includes(q) ||
        e.target.toLowerCase().includes(q) ||
        e.message.toLowerCase().includes(q),
    );
  });

  const exportLogs = () => {
    const lines = filtered().map(
      (e) => `${e.timestamp} [${e.level}] ${e.target}: ${e.message}`,
    );
    const blob = new Blob([lines.join("\n")], { type: "text/plain;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `dev-bridge-logs-${new Date().toISOString().replace(/[:.]/g, "-")}.log`;
    a.click();
    URL.revokeObjectURL(url);
  };

  return (
    <div class="space-y-5 animate-view-enter">
      <section class="v-card p-4 sm:p-5 space-y-4">
        <div class="flex flex-wrap items-center justify-between gap-3">
          <div class="flex items-center gap-2">
            <span class="i-ri-file-list-3-line text-base text-[var(--v-text-secondary)]" />
            <h2 class="text-sm font-semibold text-[var(--v-text)]">{t("logs.title")}</h2>
            <span class="px-2 py-0.5 rounded-full text-[11px] font-medium tabular-nums bg-[var(--v-subtle)] text-[var(--v-text-secondary)] border border-[var(--v-border)]">
              {filtered().length}
            </span>
          </div>

          <div class="flex flex-wrap items-center gap-2 w-full sm:w-auto">
            <select
              class="v-input h-8 py-0 w-28 text-xs"
              value={props.level}
              onChange={(e) => props.onLevelChange(e.currentTarget.value)}
            >
              <option value="ALL">{t("logs.levelAll")}</option>
              <option value="DEBUG">{t("logs.levelDebug")}</option>
              <option value="INFO">{t("logs.levelInfo")}</option>
              <option value="WARN">{t("logs.levelWarn")}</option>
              <option value="ERROR">{t("logs.levelError")}</option>
            </select>
            <div class="relative flex-1 sm:w-56">
              <span class="i-ri-search-line text-xs text-[var(--v-text-muted)] absolute left-2.5 top-1/2 -translate-y-1/2 pointer-events-none" />
              <input
                type="text"
                class="v-input pl-8 pr-7 h-8 text-xs"
                value={filter()}
                onInput={(e) => setFilter(e.currentTarget.value)}
                placeholder={t("logs.filterPlaceholder")}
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
              onClick={exportLogs}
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

        <Show
          when={filtered().length > 0}
          fallback={
            <p class="text-xs text-[var(--v-text-muted)] py-6 text-center">
              {t("logs.empty")}
            </p>
          }
        >
          <div class="overflow-x-auto rounded-xl border border-[var(--v-border)]">
            <table class="w-full border-collapse text-xs">
              <thead>
                <tr class="bg-[var(--v-subtle)] text-[var(--v-text-muted)] border-b border-[var(--v-border)]">
                  <th class="text-left font-medium px-3 py-2.5 whitespace-nowrap">
                    {t("logs.colTime")}
                  </th>
                  <th class="text-left font-medium px-3 py-2.5 whitespace-nowrap">
                    {t("logs.colLevel")}
                  </th>
                  <th class="text-left font-medium px-3 py-2.5 whitespace-nowrap">
                    {t("logs.colTarget")}
                  </th>
                  <th class="text-left font-medium px-3 py-2.5">{t("logs.colMessage")}</th>
                </tr>
              </thead>
              <tbody class="divide-y divide-[var(--v-border)]">
                <For each={filtered()}>
                  {(entry) => (
                    <tr class="hover:bg-[var(--v-subtle)]/60 transition-colors">
                      <td class="px-3 py-2 text-[var(--v-text-muted)] tabular-nums whitespace-nowrap align-top">
                        {formatTime(entry.timestamp)}
                      </td>
                      <td class="px-3 py-2 whitespace-nowrap align-top">
                        <span
                          class={`inline-flex items-center px-2 py-0.5 rounded-full text-[11px] font-medium font-mono border ${levelBadgeClass(entry.level)}`}
                        >
                          {entry.level}
                        </span>
                      </td>
                      <td class="px-3 py-2 font-mono text-[11px] text-[var(--v-text-muted)] whitespace-nowrap align-top">
                        {entry.target}
                      </td>
                      <td class="px-3 py-2 font-mono text-[11px] text-[var(--v-text)] break-words align-top">
                        {entry.message}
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
