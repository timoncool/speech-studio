import i18n from "i18next";
import { initReactI18next } from "react-i18next";
import { bundles, LANGS, type Lang } from "../locales/additions";

export { LANGS, type Lang };

// Языки КОНТЕНТА (источник/цель дубляжа) — шире локалей интерфейса. Полный набор Whisper large-v3 (99):
// весь стек их тянет — Whisper распознаёт источник (99), Gemma-4 переводит (100+), Higgs TTS v3
// озвучивает/клонирует (100+). Субтитры любой письменности (CJK/арабица/деванагари/…) рендерятся через
// системный fallback шрифтов Windows. Parakeet v3 (дефолтный ASR, быстрее) знает только 25 европейских —
// для источника вне их надо переключить движок ASR на Whisper в настройках. Нативные имена (эндонимы).
export const DUB_LANGS: { code: string; name: string }[] = [
  // топ по аудитории
  { code: "en", name: "English" },      { code: "zh", name: "中文" },
  { code: "es", name: "Español" },      { code: "hi", name: "हिन्दी" },
  { code: "ar", name: "العربية" },      { code: "pt", name: "Português" },
  { code: "ru", name: "Русский" },      { code: "ja", name: "日本語" },
  { code: "de", name: "Deutsch" },      { code: "ko", name: "한국어" },
  { code: "fr", name: "Français" },     { code: "tr", name: "Türkçe" },
  { code: "it", name: "Italiano" },     { code: "pl", name: "Polski" },
  { code: "uk", name: "Українська" },   { code: "nl", name: "Nederlands" },
  { code: "id", name: "Bahasa Indonesia" }, { code: "vi", name: "Tiếng Việt" },
  { code: "th", name: "ไทย" },          { code: "fa", name: "فارسی" },
  { code: "he", name: "עברית" },        { code: "cs", name: "Čeština" },
  { code: "sv", name: "Svenska" },      { code: "ro", name: "Română" },
  { code: "el", name: "Ελληνικά" },     { code: "hu", name: "Magyar" },
  { code: "da", name: "Dansk" },        { code: "fi", name: "Suomi" },
  { code: "bg", name: "Български" },     { code: "hr", name: "Hrvatski" },
  // остальной набор Whisper
  { code: "ms", name: "Bahasa Melayu" }, { code: "ta", name: "தமிழ்" },
  { code: "no", name: "Norsk" },        { code: "ur", name: "اردو" },
  { code: "ca", name: "Català" },       { code: "sk", name: "Slovenčina" },
  { code: "lt", name: "Lietuvių" },     { code: "sr", name: "Српски" },
  { code: "az", name: "Azərbaycan" },   { code: "sl", name: "Slovenščina" },
  { code: "et", name: "Eesti" },        { code: "lv", name: "Latviešu" },
  { code: "mk", name: "Македонски" },   { code: "eu", name: "Euskara" },
  { code: "is", name: "Íslenska" },     { code: "hy", name: "Հայերեն" },
  { code: "ne", name: "नेपाली" },        { code: "mn", name: "Монгол" },
  { code: "bs", name: "Bosanski" },     { code: "kk", name: "Қазақ" },
  { code: "sq", name: "Shqip" },        { code: "sw", name: "Kiswahili" },
  { code: "gl", name: "Galego" },       { code: "mr", name: "मराठी" },
  { code: "pa", name: "ਪੰਜਾਬੀ" },       { code: "si", name: "සිංහල" },
  { code: "km", name: "ខ្មែរ" },         { code: "af", name: "Afrikaans" },
  { code: "ka", name: "ქართული" },      { code: "be", name: "Беларуская" },
  { code: "tg", name: "Тоҷикӣ" },       { code: "gu", name: "ગુજરાતી" },
  { code: "am", name: "አማርኛ" },         { code: "uz", name: "Oʻzbek" },
  { code: "ml", name: "മലയാളം" },        { code: "te", name: "తెలుగు" },
  { code: "kn", name: "ಕನ್ನಡ" },         { code: "bn", name: "বাংলা" },
  { code: "cy", name: "Cymraeg" },      { code: "la", name: "Latina" },
  { code: "mi", name: "Māori" },        { code: "sn", name: "ChiShona" },
  { code: "yo", name: "Yorùbá" },       { code: "so", name: "Soomaali" },
  { code: "oc", name: "Occitan" },      { code: "sd", name: "سنڌي" },
  { code: "yi", name: "ייִדיש" },        { code: "lo", name: "ລາວ" },
  { code: "fo", name: "Føroyskt" },     { code: "ht", name: "Kreyòl ayisyen" },
  { code: "ps", name: "پښتو" },         { code: "tk", name: "Türkmen" },
  { code: "nn", name: "Nynorsk" },      { code: "mt", name: "Malti" },
  { code: "sa", name: "संस्कृतम्" },      { code: "lb", name: "Lëtzebuergesch" },
  { code: "my", name: "မြန်မာ" },        { code: "bo", name: "བོད་སྐད" },
  { code: "tl", name: "Tagalog" },      { code: "mg", name: "Malagasy" },
  { code: "as", name: "অসমীয়া" },       { code: "tt", name: "Татар" },
  { code: "haw", name: "ʻŌlelo Hawaiʻi" }, { code: "ln", name: "Lingála" },
  { code: "ha", name: "Hausa" },        { code: "ba", name: "Башҡорт" },
  { code: "jw", name: "Basa Jawa" },    { code: "su", name: "Basa Sunda" },
  { code: "yue", name: "粵語" },         { code: "br", name: "Brezhoneg" },
];

export function interfaceLanguageName(code: Lang): string {
  const language = DUB_LANGS.find((entry) => entry.code === code);
  if (!language) throw new Error(`missing_interface_language:${code}`);
  return language.name;
}

const isLang = (v: string): v is Lang => (LANGS as readonly string[]).includes(v);
function windowLanguage(tag: string | null) {
  if (!tag) return;
  try {
    const locale = new Intl.Locale(tag);
    if (isLang(locale.language)) {
      return { lang: locale.language, locale: locale.region ? locale.baseName : locale.language };
    }
  } catch (error) {
    if (!(error instanceof RangeError)) throw error;
  }
}

const initial = windowLanguage(new URLSearchParams(globalThis.location?.search).get("lang"))
  ?? windowLanguage(localStorage.getItem("lang"))
  ?? windowLanguage(navigator.language)
  ?? { lang: "en", locale: "en" };

const resources = Object.fromEntries(Object.entries(bundles).map(([k, v]) => [k, { t: v }]));

i18n.use(initReactI18next).init({
  resources,
  lng: initial.lang,
  fallbackLng: "en",
  defaultNS: "t",
  interpolation: { escapeValue: false },
});

// A later explicit choice, even of the same base language, supersedes detection.
let initialLocale: string | undefined = initial.locale;
i18n.on("languageChanged", () => { initialLocale = undefined; });

export function numeralLocale(language: string) {
  return language === initial.lang && initialLocale ? initialLocale : language;
}

// Keep <html lang> in sync with the ACTIVE language. The static index.html ships lang="en", which made
// Chrome treat the page as English (offering to "translate from English") even when the UI is Russian.
function updateDocument(lang: string) {
  if (typeof document === "undefined") return;
  document.documentElement.lang = lang.split("-")[0];
  const t = i18n.getFixedT(lang);
  document.title = `${t("app.name")} - ${t("app.tagline")}`;
}
updateDocument(i18n.language);
i18n.on("languageChanged", updateDocument);

// The server speaks the window's language: it is told at start and on every change.
const _tellServer = (l: string, byItself = false) => { void fetch(`${import.meta.env.VITE_API ?? ""}/settings/ui-lang`, { method: "PUT", headers: { "Content-Type": "application/json", ...(byItself ? { "x-hub-skip": "1" } : {}) }, body: JSON.stringify({ lang: l.split("-")[0] }) }).catch((error: unknown) => console.error("[ERROR] telling the server the interface language:", error)); };
_tellServer(i18n.language, true);
i18n.on("languageChanged", (l: string) => _tellServer(l));

export const setLang = (l: Lang) => { localStorage.setItem("lang", l); i18n.changeLanguage(l); };
export default i18n;
