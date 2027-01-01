// @vitest-environment happy-dom
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import { LINKS } from "../src/lib/links";
import { appVersion } from "../src/lib/appVersion";
import AboutSection from "../src/components/settings/AboutSection";
import WhatsNew from "../src/components/WhatsNew";
import news from "../src/data/news.json";
import { OPEN_SETTINGS_EVENT } from "../src/lib/settingsNav";

const feed = vi.hoisted(() => vi.fn());
vi.hoisted(() => vi.stubGlobal("fetch", vi.fn(async () => new Response(null, { status: 204 }))));
vi.mock("../src/data/news.json", () => ({ default: [] }));
vi.mock("../src/lib/studioHub", async original => ({
  ...await original<typeof import("../src/lib/studioHub")>(),
  useHubState: feed,
}));
vi.mock("../src/lib/api", async original => ({
  ...await original<typeof import("../src/lib/api")>(),
  api: { appPaths: async () => ({}), setupStatus: async () => ({ gpu: null }) },
}));
const translate = (key: string, values?: { error?: string }) => values?.error ? key + ": " + values.error : key;
vi.mock("react-i18next", async original => ({
  ...await original<typeof import("react-i18next")>(),
  useTranslation: () => ({ t: translate, i18n: { language: "ru" } }),
}));

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  feed.mockReturnValue({ items: [] });
});
afterEach(() => { vi.unstubAllGlobals(); });

it("leaves the news dialog when opening FFmpeg settings", async () => {
  news.push({ id: "ffmpeg-help", title: { ru: "FFmpeg" }, body: { ru: "Установка" },
    date: "", settings: "models:ffmpeg", settingsLabel: "FFmpeg" } as (typeof news)[number]);
  const open = vi.fn();
  window.addEventListener(OPEN_SETTINGS_EVENT, open);
  try {
    const { container } = await mount(<WhatsNew />);
    await act(async () => container.querySelector<HTMLButtonElement>('[aria-label="news.title"]')!.click());
    const link = Array.from(container.querySelectorAll<HTMLButtonElement>('[role="dialog"] button'))
      .find(button => button.textContent?.includes("FFmpeg"));
    expect(link).toBeDefined();
    await act(async () => link!.click());
    expect(open).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ detail: "models:ffmpeg" }));
    expect(container.querySelector('[role="dialog"]')).toBeNull();
  } finally {
    window.removeEventListener(OPEN_SETTINGS_EVENT, open);
    news.pop();
  }
});

it("shows the runtime version and eligible localized notes before the author, with a separate technical disclosure", async () => {
  const item = { kind: "news", eligible: true, content: { ru: { title: "Новость", body: "**Описание**" } } };
  feed.mockReturnValue({ items: [
    { ...item, id: "first", date: "2026-01-02" },
    { ...item, id: "second", date: "2026-01-01" },
    { ...item, id: "hidden", eligible: false },
  ] });
  const { container } = await mount(<><WhatsNew /><AboutSection /></>);
  expect(container.querySelector("#settings-about-studio")?.textContent).toContain(appVersion());
  const news = container.querySelector("#settings-about-news")!.parentElement!;
  expect(news.nextElementSibling?.querySelector("#settings-about-author")).not.toBeNull();
  expect(news.querySelector("article strong")?.textContent).toBe("Описание");
  expect(news.querySelectorAll("article")).toHaveLength(2);
  const [more, log] = news.querySelectorAll("details");
  expect(log.textContent).not.toContain("news.changelogNote");
  const summary = log.querySelector("summary")!;
  summary.focus();
  await act(async () => summary.click());
  expect(more.open).toBe(false);
  expect(log.textContent).toContain("news.changelogNote");
  expect(log.querySelector("li")).not.toBeNull();
  await act(async () => summary.click());
  expect(log.open).toBe(false);
  expect(document.activeElement).toBe(summary);
});

it("keeps manual update access when the feed check fails and never substitutes the log for empty news", async () => {
  const { container, rerender } = await mount(<><WhatsNew /><AboutSection /></>);
  expect(container.textContent).toContain("news.empty");
  expect(container.querySelector('[role="alert"]')).toBeNull();
  feed.mockReturnValue({ items: [], lastError: "HTTP 503" });
  await rerender(<><WhatsNew /><AboutSection /></>);
  expect(container.querySelector('[role="alert"]')?.textContent).toContain("HTTP 503");
  expect(container.querySelectorAll(`a[href="${LINKS.releases}"]`)).toHaveLength(1);
  expect(container.querySelector(`#settings-about-studio ~ div a[href="${LINKS.releases}"]`)?.textContent).toBe("uxnews.updates");
  expect(container.textContent).not.toContain("news.changelogNote");
  expect(container.querySelector("details")?.open).toBe(false);
});

it("returns focus to the report button after opening and closing twice", async () => {
  const { container } = await mount(<AboutSection />);
  const launch = container.querySelector<HTMLButtonElement>('button[aria-haspopup="dialog"]')!;
  launch.focus();
  for (let attempt = 0; attempt < 2; attempt++) {
    await act(async () => launch.click());
    expect(document.querySelector('[role="dialog"]')).not.toBeNull();
    await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
    expect(document.querySelector('[role="dialog"]')).toBeNull();
    expect(document.activeElement).toBe(launch);
  }
});
