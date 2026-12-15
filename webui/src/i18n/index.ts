import { createSignal } from "solid-js";
import type { TaskSnapshot, TunnelStateKind, UpdateStateKind } from "../api";
import { en, type MessageKey } from "./en";
import { zh } from "./zh";

export type Locale = "en" | "zh";
export type { MessageKey };

const STORAGE_KEY = "dev_bridge_locale";

const MESSAGES: Record<Locale, Record<MessageKey, string>> = { en, zh };

function detectInitialLocale(): Locale {
  if (typeof window === "undefined") return "en";
  try {
    const saved = window.localStorage.getItem(STORAGE_KEY);
    if (saved === "en" || saved === "zh") return saved;
  } catch {
    // ignore storage access errors
  }
  const navLang = (window.navigator?.language ?? "").toLowerCase();
  return navLang.startsWith("zh") ? "zh" : "en";
}

function applyHtmlLang(loc: Locale) {
  if (typeof document === "undefined") return;
  document.documentElement.lang = loc === "zh" ? "zh-CN" : "en";
}

const initialLocale = detectInitialLocale();
applyHtmlLang(initialLocale);

const [locale, setLocaleSignal] = createSignal<Locale>(initialLocale);

export { locale };

export function setLocale(next: Locale) {
  setLocaleSignal(next);
  applyHtmlLang(next);
  try {
    window.localStorage.setItem(STORAGE_KEY, next);
  } catch {
    // ignore storage access errors
  }
}

export function toggleLocale() {
  setLocale(locale() === "zh" ? "en" : "zh");
}

export function t(
  key: MessageKey,
  params?: Record<string, string | number>,
): string {
  const dict = MESSAGES[locale()];
  let text = dict[key] ?? en[key];
  if (params) {
    for (const [k, v] of Object.entries(params)) {
      text = text.replaceAll(`{${k}}`, String(v));
    }
  }
  return text;
}

export function formatTime(timestamp: string): string {
  return new Date(timestamp).toLocaleTimeString(
    locale() === "zh" ? "zh-CN" : "en-US",
  );
}

export function tunnelStateLabel(state?: TunnelStateKind | null): string {
  if (!state) return t("tunnel.state.unknown");
  return t(`tunnel.state.${state}`);
}

export function taskStatusLabel(status: TaskSnapshot["status"]): string {
  return t(`tasks.status.${status}`);
}

export function updateStateLabel(state: UpdateStateKind): string {
  return t(`update.state.${state}`);
}
