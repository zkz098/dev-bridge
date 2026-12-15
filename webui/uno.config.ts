import { defineConfig } from "unocss";
import presetWind3 from "@unocss/preset-wind3";
import presetIcons from "@unocss/preset-icons";

export default defineConfig({
  presets: [
    presetWind3({
      dark: "class",
    }),
    presetIcons({
      scale: 1.2,
      extraProperties: {
        display: "inline-block",
        "vertical-align": "middle",
      },
    }),
  ],
  theme: {
    fontFamily: {
      sans: '"Inter", -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, "Helvetica Neue", Arial, sans-serif',
      mono: '"JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace',
    },
  },
  shortcuts: {
    "v-card":
      "rounded-xl border border-[var(--v-border)] bg-[var(--v-surface)] transition-colors",
    "v-card-elevated":
      "rounded-xl border border-[var(--v-border)] bg-[var(--v-elevated)] transition-colors",
    "v-input":
      "w-full px-3 py-2 rounded-lg text-sm bg-[var(--v-input)] text-[var(--v-text)] border border-[var(--v-border)] focus:outline-none focus:border-[var(--v-border-hover)] focus:ring-2 focus:ring-sky-500/20 placeholder:text-[var(--v-text-muted)] transition-colors",
    "v-btn":
      "inline-flex items-center justify-center gap-1.5 h-8 px-3 rounded-lg text-xs font-medium border border-[var(--v-border)] bg-[var(--v-surface)] hover:bg-[var(--v-subtle)] hover:border-[var(--v-border-hover)] text-[var(--v-text)] cursor-pointer transition-all duration-150 active:scale-[0.97] disabled:opacity-50 disabled:cursor-not-allowed",
    "v-btn-primary":
      "inline-flex items-center justify-center gap-1.5 h-8 px-3.5 rounded-lg text-xs font-medium border border-transparent bg-[#171717] text-white hover:bg-[#2e2e2e] dark:bg-[#ededed] dark:text-[#0d0f12] dark:hover:bg-white cursor-pointer transition-all duration-150 active:scale-[0.97] disabled:opacity-50 disabled:cursor-not-allowed",
    "v-btn-success":
      "inline-flex items-center justify-center gap-1.5 h-8 px-3.5 rounded-lg text-xs font-medium border border-emerald-600/30 bg-emerald-600 hover:bg-emerald-500 text-white cursor-pointer transition-all duration-150 active:scale-[0.97] disabled:opacity-50 disabled:cursor-not-allowed",
    "v-btn-danger":
      "inline-flex items-center justify-center gap-1.5 h-8 px-3.5 rounded-lg text-xs font-medium border border-rose-600/30 bg-rose-600 hover:bg-rose-500 text-white cursor-pointer transition-all duration-150 active:scale-[0.97] disabled:opacity-50 disabled:cursor-not-allowed",
    "v-btn-danger-soft":
      "inline-flex items-center justify-center gap-1.5 h-8 px-3 rounded-lg text-xs font-medium border border-rose-500/25 bg-rose-500/10 hover:bg-rose-500/18 text-rose-700 dark:text-rose-400 cursor-pointer transition-all duration-150 active:scale-[0.97] disabled:opacity-50 disabled:cursor-not-allowed",
  },
});
