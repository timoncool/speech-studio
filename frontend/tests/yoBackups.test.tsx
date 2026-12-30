import { createInstance } from "i18next";
import { I18nextProvider } from "react-i18next";
import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import YoBackups from "../src/components/setup/YoBackups";
import type { SetupStatus } from "../src/lib/api";
import translations from "../src/locales/additions/yoBackups.json";

const folder = "E:\\Мои модели\\ruaccent-backups";
const userPath = "E:\\Мои модели\\ruaccent\\user\\yo_words.json.gz";

async function render(info: SetupStatus["yoBackups"], lang: keyof typeof translations = "ru") {
  const i18n = createInstance();
  await i18n.init({ lng: lang, resources: { [lang]: { translation: translations[lang] } } });
  return renderToStaticMarkup(<I18nextProvider i18n={i18n}><YoBackups info={info} /></I18nextProvider>);
}

it("omits the notice for older servers and shows the user path before any backup", async () => {
  expect(await render(undefined)).toBe("");
  const html = await render({ folder, userPath, count: 0 });
  expect(html).toContain(userPath);
  expect(html).not.toContain(folder);
  expect(html).not.toContain(translations.ru.yoBackups.restore);
});

it("distinguishes an inaccessible folder from an empty one", async () => {
  const html = await render({ folder, userPath, count: null });
  expect(html).toContain(userPath);
  expect(html).toContain(translations.ru.yoBackups.unavailable);
  expect(html).not.toContain(folder);
});

it.each(["en", "ru", "zh", "es", "pt", "fr", "tr"] as const)("shows moved paths and manual recovery in %s", async lang => {
  const html = await render({ folder, userPath, count: 12345 }, lang);
  const strings = translations[lang].yoBackups;
  expect(html).toContain(userPath);
  expect(html).toContain(folder);
  expect(html).toContain(strings.user);
  expect(html).toContain(strings.saved.replace("{{n}}", (12345).toLocaleString(lang)));
  expect(html).toContain(strings.restore);
});
