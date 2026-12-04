// Tiny reactive i18n for OfficeBuddy. OWNER: workstream E2.
// Usage: import { t } from "$lib/i18n"; t("chat.send"), t("search.reading", { done: 1, total: 9 }).
// Reactive: t() reads i18n.lang ($state), so templates re-render when the language changes.
import { en } from "./en";
import { et } from "./et";
import { wbEn } from "./wb.en";
import { wbEt } from "./wb.et";

export type Lang = "en" | "et";
export type Params = Record<string, string | number | null | undefined>;

const enAll: Record<string, string> = { ...en, ...wbEn };
const dicts: Record<Lang, Record<string, string>> = { en: enAll, et: { ...et, ...wbEt } };
const STORAGE_KEY = "officebuddy.uiLanguage";

function initialLang(): Lang {
  try {
    const saved = localStorage.getItem(STORAGE_KEY);
    if (saved === "en" || saved === "et") return saved;
    if (typeof navigator !== "undefined" && navigator.language?.toLowerCase().startsWith("et")) return "et";
  } catch {
    /* no storage */
  }
  return "en";
}

class I18n {
  lang = $state<Lang>(initialLang());

  /** Locale tag for Intl formatting. */
  get locale(): string {
    return this.lang === "et" ? "et-EE" : "en-GB";
  }

  set(lang: string | null | undefined) {
    const l: Lang = lang === "et" ? "et" : "en";
    this.lang = l;
    try {
      localStorage.setItem(STORAGE_KEY, l);
      document.documentElement.lang = l;
    } catch {
      /* ignore */
    }
  }
}

export const i18n = new I18n();

function interpolate(s: string, params?: Params): string {
  if (!params) return s;
  return s.replace(/\{(\w+)\}/g, (m, k: string) => {
    const v = params[k];
    return v === undefined || v === null ? m : String(v);
  });
}

/** Translate a key. Falls back to English, then to the key itself. */
export function t(key: string, params?: Params): string {
  const d = dicts[i18n.lang] ?? enAll;
  const s = d[key] ?? enAll[key] ?? key;
  return interpolate(s, params);
}

/** Plural helper: uses `${key}.one` when n === 1, otherwise `${key}.other`. `{n}` is formatted. */
export function tn(key: string, n: number, params?: Params): string {
  const k = n === 1 ? `${key}.one` : `${key}.other`;
  return t(k, { n: formatNumber(n), ...params });
}

// Intl formatters are costly to construct; keep one per locale + digits (formatNumber runs in lists/status lines).
const numberFormats = new Map<string, Intl.NumberFormat>();
export function formatNumber(n: number, digits = 0): string {
  try {
    const key = `${i18n.locale}|${digits}`;
    let f = numberFormats.get(key);
    if (!f) numberFormats.set(key, (f = new Intl.NumberFormat(i18n.locale, { maximumFractionDigits: digits })));
    return f.format(n);
  } catch {
    return String(n);
  }
}

/** Localized model name/description from the catalog (backend provides Estonian variants). */
export function modelName(m: { name: string; nameEt?: string | null }): string {
  return i18n.lang === "et" && m.nameEt ? m.nameEt : m.name;
}
export function modelDescription(m: { description: string; descriptionEt?: string | null }): string {
  return i18n.lang === "et" && m.descriptionEt ? m.descriptionEt : m.description;
}
