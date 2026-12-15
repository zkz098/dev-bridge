import { For, Show } from "solid-js";
import { t } from "../i18n";
import { NAV_ITEMS, type TabKey } from "./nav";

interface MobileNavProps {
  tab: TabKey;
  onSelectTab: (tab: TabKey) => void;
  pendingCount: number;
  updateAvailable: boolean;
}

export function MobileNav(props: MobileNavProps) {
  return (
    <nav
      aria-label={t("nav.mobileAria")}
      class="lg:hidden fixed bottom-0 inset-x-0 z-40 border-t border-[var(--v-border)] bg-white/90 dark:bg-[#13161b]/92 backdrop-blur-xl pb-[env(safe-area-inset-bottom)]"
    >
      <div class="grid grid-cols-7 h-15">
        <For each={NAV_ITEMS}>
          {(item) => {
            const active = () => props.tab === item.key;
            const showDot = () =>
              (item.key === "approvals" && props.pendingCount > 0) ||
              (item.key === "update" && props.updateAvailable);

            return (
              <button
                type="button"
                onClick={() => props.onSelectTab(item.key)}
                class={`relative flex flex-col items-center justify-center gap-1 bg-transparent border-0 cursor-pointer transition-colors duration-200 active:scale-95 ${
                  active()
                    ? "text-[var(--v-text)] font-medium"
                    : "text-[var(--v-text-muted)]"
                }`}
              >
                <span
                  class={`absolute top-0 left-1/2 -translate-x-1/2 h-0.5 rounded-full transition-all duration-200 ${
                    active()
                      ? "w-7 bg-[var(--v-text)] opacity-100"
                      : "w-0 bg-transparent opacity-0"
                  }`}
                />
                <span class="relative">
                  <span class={`${item.icon} text-lg`} />
                  <Show when={showDot()}>
                    <span class="absolute -top-0.5 -right-1 w-2 h-2 rounded-full bg-amber-500 ring-2 ring-white dark:ring-[#13161b]" />
                  </Show>
                </span>
                <span class="text-[10px] leading-none truncate max-w-full px-0.5">
                  {t(item.labelKey)}
                </span>
              </button>
            );
          }}
        </For>
      </div>
    </nav>
  );
}
