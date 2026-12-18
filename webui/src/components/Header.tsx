import { For, Show } from "solid-js";
import type { StatusResponse, TunnelStateKind } from "../api";
import { t, toggleLocale } from "../i18n";
import { theme, toggleTheme } from "../theme";
import { NAV_ITEMS, type TabKey } from "./nav";

export type NotifyState = "enabled" | "muted" | "denied" | "unsupported";

interface HeaderProps {
  tab: TabKey;
  onSelectTab: (tab: TabKey) => void;
  sseConnected: boolean;
  status: StatusResponse | null;
  pendingCount: number;
  runningTasks: number;
  tunnelState?: TunnelStateKind;
  updateAvailable: boolean;
  readOnly?: boolean;
  hasConfig: boolean;
  onToggleReadOnly: () => void;
  notifyState: NotifyState;
  onToggleNotify: () => void;
}

export function Header(props: HeaderProps) {
  const tunnelDotColor = () => {
    if (props.tunnelState === "running") return "bg-emerald-500";
    if (props.tunnelState === "starting") return "bg-amber-500";
    if (props.tunnelState === "error") return "bg-rose-500";
    return "bg-zinc-400 dark:bg-zinc-600";
  };

  return (
    <header class="sticky top-0 z-40 border-b border-[var(--v-border)] bg-white/80 dark:bg-[#0d0f12]/80 backdrop-blur-xl transition-colors">
      <div class="max-w-7xl mx-auto px-4 sm:px-6 h-14 flex items-center justify-between gap-3">
        {/* Brand + Live SSE Status */}
        <div class="flex items-center gap-2.5 sm:gap-3 shrink-0">
          <div class="w-8 h-8 rounded-lg bg-[#171717] dark:bg-[#ededed] text-white dark:text-[#0d0f12] flex items-center justify-center shrink-0 shadow-sm transition-transform duration-200 hover:scale-105">
            <span class="i-ri-terminal-window-fill text-base" />
          </div>
          <div class="flex items-center gap-2 shrink-0">
            <h1 class="text-sm sm:text-base font-semibold tracking-tight text-[var(--v-text)] whitespace-nowrap">
              dev-bridge
            </h1>
            <Show when={props.status}>
              {(s) => (
                <span class="hidden sm:inline-flex items-center px-1.5 py-0.5 rounded-md text-[11px] font-mono font-medium bg-[var(--v-subtle)] text-[var(--v-text-secondary)] border border-[var(--v-border)] tabular-nums">
                  v{s().version}
                </span>
              )}
            </Show>
            <span
              class={`inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full text-[11px] font-medium border transition-colors whitespace-nowrap shrink-0 ${
                props.sseConnected
                  ? "bg-emerald-500/10 text-emerald-700 border-emerald-500/20 dark:text-emerald-400 dark:border-emerald-500/25"
                  : "bg-amber-500/10 text-amber-700 border-amber-500/25 dark:text-amber-400 dark:border-amber-500/30"
              }`}
              title={
                props.sseConnected
                  ? t("header.sseConnectedTitle")
                  : t("header.sseReconnectingTitle")
              }
            >
              <span class="relative flex h-1.5 w-1.5">
                <Show when={props.sseConnected}>
                  <span class="animate-pulse-ring absolute inline-flex h-full w-full rounded-full bg-emerald-500" />
                </Show>
                <span
                  class={`relative inline-flex rounded-full h-1.5 w-1.5 ${
                    props.sseConnected ? "bg-emerald-500" : "bg-amber-500"
                  }`}
                />
              </span>
              <span class="hidden sm:inline">
                {props.sseConnected
                  ? t("header.sseConnected")
                  : t("header.sseReconnecting")}
              </span>
            </span>
          </div>
        </div>

        {/* Desktop Segmented Navigation */}
        <nav
          aria-label={t("nav.primaryAria")}
          class="hidden lg:flex items-center gap-0.5 xl:gap-1 p-1 rounded-xl bg-[var(--v-subtle)] border border-[var(--v-border)] shrink-0"
        >
          <For each={NAV_ITEMS}>
            {(item) => {
              const active = () => props.tab === item.key;
              return (
                <button
                  type="button"
                  onClick={() => props.onSelectTab(item.key)}
                  class={`px-2.5 xl:px-3 py-1.5 rounded-lg text-xs font-medium flex items-center gap-1.5 whitespace-nowrap shrink-0 transition-all duration-150 cursor-pointer border-0 active:scale-[0.97] ${
                    active()
                      ? "bg-[var(--v-elevated)] text-[var(--v-text)] shadow-sm ring-1 ring-black/5 dark:ring-white/10"
                      : "bg-transparent text-[var(--v-text-secondary)] hover:text-[var(--v-text)]"
                  }`}
                >
                  <span class={`${item.icon} text-sm shrink-0`} />
                  <span>{t(item.labelKey)}</span>
                  <Show when={item.key === "approvals" && props.pendingCount > 0}>
                    <span class="ml-0.5 px-1.5 py-0.2 rounded-full text-[10px] font-semibold tabular-nums bg-amber-500/15 text-amber-700 dark:text-amber-300 border border-amber-500/25">
                      {props.pendingCount}
                    </span>
                  </Show>
                  <Show when={item.key === "tunnel" && props.tunnelState}>
                    <span class={`w-1.5 h-1.5 rounded-full ${tunnelDotColor()}`} />
                  </Show>
                  <Show when={item.key === "tasks" && props.runningTasks > 0}>
                    <span class="ml-0.5 px-1.5 py-0.2 rounded-full text-[10px] font-semibold tabular-nums bg-sky-500/15 text-sky-700 dark:text-sky-300 border border-sky-500/25">
                      {props.runningTasks}
                    </span>
                  </Show>
                  <Show when={item.key === "update" && props.updateAvailable}>
                    <span class="w-1.5 h-1.5 rounded-full bg-amber-500" />
                  </Show>
                </button>
              );
            }}
          </For>
        </nav>

        {/* Right Controls: Read-Only Lock + Auth Pill + Language + Theme */}
        <div class="flex items-center gap-2 shrink-0">
          <Show when={props.hasConfig}>
            <button
              type="button"
              onClick={props.onToggleReadOnly}
              title={
                props.readOnly
                  ? t("header.readOnlyOnTitle")
                  : t("header.readOnlyOffTitle")
              }
              class={`h-8 px-2.5 rounded-lg text-xs font-medium border flex items-center gap-1.5 whitespace-nowrap cursor-pointer transition-all duration-150 active:scale-[0.97] ${
                props.readOnly
                  ? "bg-rose-500/12 text-rose-700 dark:text-rose-400 border-rose-500/30 hover:bg-rose-500/20"
                  : "bg-[var(--v-surface)] text-[var(--v-text-secondary)] hover:text-[var(--v-text)] border-[var(--v-border)] hover:bg-[var(--v-subtle)]"
              }`}
            >
              <span
                class={`text-sm shrink-0 ${
                  props.readOnly ? "i-ri-lock-2-fill" : "i-ri-lock-unlock-line"
                }`}
              />
              <span class="hidden sm:inline">
                {props.readOnly ? t("header.readOnlyOn") : t("header.readOnlyOff")}
              </span>
            </button>
          </Show>

          <Show when={props.status}>
            {(s) => (
              <span
                title={t("header.signedInAs", { user: s().user })}
                class={`hidden xl:inline-flex items-center gap-1.5 h-8 px-2.5 rounded-lg text-[11px] font-medium border whitespace-nowrap ${
                  s().auth_enabled
                    ? "bg-emerald-500/10 text-emerald-700 dark:text-emerald-400 border-emerald-500/20"
                    : "bg-amber-500/10 text-amber-700 dark:text-amber-400 border-amber-500/20"
                }`}
              >
                <span
                  class={`text-xs ${
                    s().auth_enabled ? "i-ri-shield-keyhole-line" : "i-ri-alert-line"
                  }`}
                />
                <span>
                  {s().auth_enabled ? t("common.authCfAccess") : t("common.authLocal")}
                </span>
              </span>
            )}
          </Show>

          <Show when={props.notifyState !== "unsupported"}>
            <button
              type="button"
              onClick={props.onToggleNotify}
              aria-label={t("header.notifyAria")}
              title={
                props.notifyState === "enabled"
                  ? t("header.notifyEnabledTitle")
                  : props.notifyState === "denied"
                    ? t("header.notifyDeniedTitle")
                    : t("header.notifyEnableTitle")
              }
              class={`h-8 w-8 rounded-lg border flex items-center justify-center cursor-pointer transition-all duration-150 active:scale-[0.95] ${
                props.notifyState === "enabled"
                  ? "border-emerald-500/30 bg-emerald-500/10 text-emerald-700 dark:text-emerald-400 hover:bg-emerald-500/15"
                  : props.notifyState === "denied"
                    ? "border-[var(--v-border)] bg-[var(--v-subtle)] text-[var(--v-text-muted)] opacity-60"
                    : "border-[var(--v-border)] bg-[var(--v-surface)] hover:bg-[var(--v-subtle)] hover:border-[var(--v-border-hover)] text-[var(--v-text-secondary)] hover:text-[var(--v-text)]"
              }`}
            >
              <span
                class={
                  props.notifyState === "enabled"
                    ? "i-ri-notification-3-fill text-sm"
                    : "i-ri-notification-off-line text-sm"
                }
              />
            </button>
          </Show>

          <button
            type="button"
            onClick={toggleLocale}
            aria-label={t("header.toggleLangAria")}
            title={t("header.switchLangTitle")}
            class="h-8 px-2 rounded-lg border border-[var(--v-border)] bg-[var(--v-surface)] hover:bg-[var(--v-subtle)] hover:border-[var(--v-border-hover)] text-[var(--v-text-secondary)] hover:text-[var(--v-text)] flex items-center justify-center gap-1 text-xs font-medium whitespace-nowrap cursor-pointer transition-all duration-150 active:scale-[0.95]"
          >
            <span class="i-ri-translate-2 text-sm shrink-0" />
            <span>{t("header.langButtonLabel")}</span>
          </button>

          <button
            type="button"
            onClick={toggleTheme}
            aria-label={t("header.toggleThemeAria")}
            title={
              theme() === "dark" ? t("header.switchToLight") : t("header.switchToDark")
            }
            class="h-8 w-8 rounded-lg border border-[var(--v-border)] bg-[var(--v-surface)] hover:bg-[var(--v-subtle)] hover:border-[var(--v-border-hover)] text-[var(--v-text-secondary)] hover:text-[var(--v-text)] flex items-center justify-center cursor-pointer transition-all duration-150 active:scale-[0.95]"
          >
            <span
              class={
                theme() === "dark" ? "i-ri-sun-line text-sm" : "i-ri-moon-clear-line text-sm"
              }
            />
          </button>
        </div>
      </div>
    </header>
  );
}
