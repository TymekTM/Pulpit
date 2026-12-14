import { createI18n } from "vue-i18n";
import { ref } from "vue";
import { api } from "./api.js";
import en from "./locales/en.json";
import pl from "./locales/pl.json";
import plModals from "./locales/pl-modals.json";
import plChrome from "./locales/pl-chrome.json";

export const LANG_CHOICES = ["auto", "pl", "en"];
const systemLang = () => (typeof navigator !== "undefined" ? navigator.language : "");

export function resolveLocale(stored, sysLang) {
  if (stored === "pl" || stored === "en") return stored;
  return String(sysLang || "").toLowerCase().startsWith("pl") ? "pl" : "en";
}

function plPlural(choice, choicesLength) {
  if (choicesLength < 3) return choice === 1 ? 0 : 1;
  if (choice === 1) return 0;
  const m10 = choice % 10, m100 = choice % 100;
  return m10 >= 2 && m10 <= 4 && (m100 < 12 || m100 > 14) ? 1 : 2;
}

export const i18n = createI18n({
  legacy: false, globalInjection: false, locale: resolveLocale("auto", systemLang()), fallbackLocale: "en",
  messages: { en, pl: { ...plChrome, ...plModals, ...pl } }, pluralRules: { pl: plPlural },
  fallbackFormat: true, missingWarn: false, fallbackWarn: false, warnHtmlMessage: false,
});

export const t = i18n.global.t;
export const uiLang = ref("auto");

function applyLang(lang) {
  uiLang.value = lang;
  const loc = resolveLocale(lang, systemLang());
  i18n.global.locale.value = loc;
  if (typeof document !== "undefined") document.documentElement.lang = loc;
}

export async function initUiLang() {
  let choice = "auto";
  try {
    const s = await api.getSettings();
    if (LANG_CHOICES.includes(s?.lang)) choice = s.lang;
  } catch {}
  applyLang(choice);
  api.setLang(choice, resolveLocale(choice, systemLang())).catch(() => {});
}

export async function setUiLang(lang) {
  if (!LANG_CHOICES.includes(lang)) throw new Error(`unknown language: ${lang}`);
  const prev = uiLang.value;
  applyLang(lang);
  try { await api.setLang(lang, resolveLocale(lang, systemLang())); }
  catch (e) { applyLang(prev); throw e; }
}

export function setLocaleForTest(locale) { i18n.global.locale.value = locale; }
