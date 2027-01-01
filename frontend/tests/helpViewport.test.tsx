import { act } from "react";
import { afterAll, afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import ResourceMonitor from "../src/components/ResourceMonitor";
import TopBar from "../src/components/shell/TopBar";
import { coveringLayerOpen } from "../src/lib/escape";
import i18n, { LANGS } from "../src/lib/i18n";
import { binding } from "../src/lib/shortcuts";
import { AUTHOR_LINKS, DONATE, LINKS } from "../src/lib/links";
import type { EngineCaps } from "../src/lib/speech";
import { pageZoom, setUiScale } from "../src/lib/uiScale";
import { useStore } from "../src/store";
import { mount } from "./support/mounted";

const server = vi.hoisted(() => {
  const engines: EngineCaps[] = Array.from({ length: 16 }, (_, index) => ({
    id: `engine-${index}`, name: `Voice ${index} ${"Multilingual".repeat(5)}`,
    languages: ["en", "ru", "pt"], params: [], seed_modes: ["fixed"], tag_format: "<tag>",
    tags: [["style", ["whisper", "laugh"]]], sentence_tags: [], glued_tags: [],
    direction: true, direction_presets_only: false, clone: "none", continuation: false,
    streaming: false, deterministic_seed: true, max_chars: 512,
    reads: { stress: true, yo: true, phonemes: false, accent: false },
    presets: [], needs_voice: false, ref_text_required: false, ref_max_secs: null,
    unavailable: index === 0 ? "Not installed" : null,
  }));
  const unexpected: string[] = [];
  vi.stubGlobal("fetch", async (url: string, init?: RequestInit) => {
    const path = new URL(url, "http://localhost").pathname;
    const method = init?.method ?? "GET";
    if (method === "PUT" && path === "/settings/ui-lang") return Response.json({});
    if (method === "GET") {
      switch (path) {
        case "/v1/hub/state": return Response.json({
          items: [], privacyError: null, local_only: true, news: { enabled: false },
          telemetry: { enabled: false, acknowledged: true, disabledByEnv: false, install: null },
        });
        case "/journal": return Response.json([]);
        case "/mic/state": return Response.json({ on: false });
        case "/hw/snapshot": return Response.json({ totalRam: 4096, usedRam: 2048 });
        case "/engines": return Response.json({ engines });
        case "/engine/presets":
        case "/engine/capabilities":
        case "/setup/catalogue":
        case "/setup/status": return new Response("offline", { status: 503 });
      }
    }
    unexpected.push(`${method} ${url}`);
    throw new Error("Unexpected request: " + unexpected.at(-1));
  });
  return { engines, unexpected };
});

let unmount: () => Promise<void>;

beforeEach(async () => {
  vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "setTimeout", "clearTimeout"] });
  vi.stubGlobal("__APP_VERSION__", "1.0.0");
  vi.stubGlobal("innerWidth", 375);
  vi.stubGlobal("innerHeight", 812);
  vi.spyOn(navigator.clipboard, "writeText").mockResolvedValue(undefined);
  setUiScale(150);
  await i18n.changeLanguage("ru");
  localStorage.setItem("fl:monitor:on", "1");
  useStore.setState({ ...useStore.getInitialState(), stage: "ready" });
  // Only the strip's intrinsic measurements are missing; the real layout hook chooses the menu.
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockImplementation(function (this: HTMLElement) {
    return this.matches("header") ? window.innerWidth / pageZoom() : 0;
  });
  vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockImplementation(function (this: HTMLElement) {
    if (!this.hasAttribute("data-fit")) return 0;
    return this.dataset.fit === "full" ? 1220 : 540;
  });
});

afterEach(async () => {
  await unmount();
  vi.clearAllTimers();
  vi.useRealTimers();
  vi.restoreAllMocks();
  localStorage.clear();
  document.documentElement.style.zoom = "";
  expect(coveringLayerOpen()).toBe(false);
  expect(server.unexpected.splice(0)).toEqual([]);
});

afterAll(() => { vi.unstubAllGlobals(); });

async function shell() {
  const mounted = await mount(<><TopBar /><ResourceMonitor /></>);
  unmount = mounted.unmount;
}

function button(label: string) {
  const control = Array.from(document.querySelectorAll("button")).find(
    (el) => !el.closest("[inert]") && el.getAttribute("aria-label") === label,
  );
  expect(control, label).toBeDefined();
  return control!;
}

async function input(action: () => void) {
  await act(async () => { action(); });
  await act(async () => { await vi.advanceTimersByTimeAsync(0); });
}

function click(target: HTMLElement, pointerType: "mouse" | "touch") {
  return input(() => {
    const event = { bubbles: true, pointerType, isPrimary: true };
    target.dispatchEvent(new PointerEvent("pointerdown", event));
    if (target instanceof HTMLButtonElement) target.focus();
    target.dispatchEvent(new PointerEvent("pointerup", event));
    target.dispatchEvent(new PointerEvent("click", event));
  });
}

function key(key: string, shiftKey = false) {
  return input(() => {
    const target = document.activeElement as HTMLElement;
    const allowed = target.dispatchEvent(new KeyboardEvent("keydown", { key, shiftKey, bubbles: true, cancelable: true }));
    target.dispatchEvent(new KeyboardEvent("keyup", { key, shiftKey, bubbles: true }));
    // happy-dom does not perform default Tab traversal or button activation.
    if (!allowed) return;
    if (key === "Tab") {
      const order = Array.from(document.querySelectorAll<HTMLElement>('button, select, a[href], [tabindex="0"]'))
        .filter((el) => !el.closest("[inert], [disabled], [hidden]"));
      order[order.indexOf(target) + (shiftKey ? -1 : 1)].focus();
    }
    if ((key === "Enter" || key === " ") && target instanceof HTMLButtonElement) target.click();
  });
}

function layerIndex(layer: Element) {
  const match = layer.className.match(/\bz-\[?(\d+)\]?/);
  expect(match).not.toBeNull();
  return Number(match![1]);
}

function help() {
  const dialog = document.querySelector<HTMLElement>('header > div > [role="dialog"][aria-modal="true"][aria-labelledby="help-title"]')!;
  expect(dialog.querySelector("#help-title")!.textContent).toBe(i18n.t("help.title"));
  const close = dialog.querySelector("button")!;
  expect(close.getAttribute("aria-label")).toBe(i18n.t("a11y.close"));
  expect(document.activeElement).toBe(close);
  const scrim = dialog.parentElement!;
  const monitor = document.querySelector(`button[title="${i18n.t("float.dock")}"]`)!.closest(".fixed")!;
  expect(layerIndex(monitor)).toBe(50);
  expect(layerIndex(scrim)).toBeGreaterThan(layerIndex(monitor));
  // happy-dom has no layout: verify the applied sizing constraints, not simulated rectangles.
  expect([...scrim.classList]).toEqual(expect.arrayContaining(["fixed", "inset-0", "flex", "items-center", "justify-center"]));
  expect(dialog.className).not.toMatch(/v[wh]/);
  expect([...dialog.classList]).toEqual(expect.arrayContaining([
    "w-[94%]", "max-w-[760px]", "h-[92%]", "min-w-0", "min-h-0", "flex-col", "wrap-anywhere", "[container-type:size]",
  ]));
  expect([...close.classList]).toEqual(expect.arrayContaining(["shrink-0", "size-11"]));
  const body = dialog.querySelector<HTMLElement>('[role="region"][aria-labelledby="help-title"]')!;
  expect(body.contains(close)).toBe(false);
  expect([...body.classList]).toEqual(expect.arrayContaining(["min-h-0", "overflow-y-auto", "overscroll-contain"]));
  expect(body.querySelector("ol li")!.textContent).toContain(i18n.getResource(i18n.language, "t", "help.how")[0]);
  const table = body.querySelector("table")!;
  expect(table.querySelectorAll("tbody tr")).toHaveLength(server.engines.length);
  expect(table.textContent).toContain(server.engines.at(-1)!.name);
  const scroll = table.closest<HTMLElement>('[role="region"]')!;
  expect(scroll.classList.contains("overflow-x-auto")).toBe(true);
  expect(scroll.getAttribute("aria-label")).toBe(i18n.t("engineTable.title"));
  const last = Array.from(body.querySelectorAll("a")).at(-1)!;
  const page = new URL(DONATE.page);
  page.searchParams.set("from", "app");
  page.searchParams.set("lang", i18n.resolvedLanguage ?? i18n.language);
  expect(last.href).toBe(page.href);
  expect(last.textContent).toBe(i18n.t("help.supportPageButton"));
  const author = body.querySelector('[aria-labelledby="help-about-author"]')!;
  expect(author.textContent).toContain(i18n.t("help.authorLede"));
  expect(Array.from(author.querySelectorAll("a"), a => [a.href, a.textContent])).toEqual(
    AUTHOR_LINKS.map(link => [link.url, link.network + " · " + link.name]),
  );
  expect(body.querySelector(`a[href="${LINKS.repo}"]`)).not.toBeNull();
  expect(body.querySelector(`a[href="${DONATE.lava}"]`)?.textContent).toContain(i18n.t("help.donateAnyCountryMeta"));
  expect(body.querySelector(`a[href="${DONATE.boosty}"]`)?.textContent).toContain(i18n.t("help.donateRussiaCisMeta"));
  return { dialog, close, scrim, body, scroll, table, last };
}

describe("HelpModal", () => {
  it.each(LANGS)("setup: keys and nested settings (%s)", async (language) => {
    await i18n.changeLanguage(language);
    useStore.setState({ stage: "setup" });
    await shell();
    const more = button(i18n.t("nav.more"));
    more.focus();
    await key("Enter");
    expect(document.activeElement).toBe(button(`${i18n.t("hotkeys.palette")} (${binding("palette")})`));
    await key("Tab");
    expect(document.activeElement).toBe(button(`${i18n.t("help.title")} (${binding("help")})`));
    await key(" ");
    const { dialog, scrim, body, scroll, table } = help();
    const [guideTab, engineTab, aboutTab] = dialog.querySelectorAll<HTMLButtonElement>("nav button");
    expect(guideTab.getAttribute("aria-current")).toBe("page");
    for (const tab of [guideTab, engineTab, aboutTab]) {
      await key("Tab");
      expect(document.activeElement).toBe(tab);
    }
    await key("Tab");
    expect(document.activeElement).toBe(body);
    const guide = body.querySelector<HTMLButtonElement>('button[aria-haspopup="dialog"]')!;
    expect(guide.textContent).toBe(i18n.t("transferGuide.title"));
    await key("Tab");
    expect(document.activeElement).toBe(guide);
    await key("Tab", true);
    expect(document.activeElement).toBe(body);
    await key("Tab");
    expect(document.activeElement).toBe(guide);
    await key("Enter");
    const article = document.querySelector<HTMLElement>('body > div > [role="dialog"][aria-modal="true"]')!;
    expect(article.querySelector("h2")!.textContent).toBe(i18n.t("transferGuide.title"));
    expect(dialog.hasAttribute("inert")).toBe(true);
    const articleClose = article.querySelector("button")!;
    const reader = article.querySelector('[role="region"]')!;
    await act(async () => { await vi.dynamicImportSettled(); });
    expect(reader.getAttribute("lang")).toBe(language);
    expect(reader.getAttribute("aria-busy")).toBe("false");
    expect(reader.querySelector("h3")?.textContent).toBeTruthy();
    expect(document.activeElement).toBe(articleClose);
    await key("Tab");
    expect(document.activeElement).toBe(reader);
    await key("Tab");
    expect(document.activeElement).toBe(articleClose);
    await key("Tab", true);
    expect(document.activeElement).toBe(reader);
    await key("Escape");
    expect(article.isConnected).toBe(false);
    expect(dialog.isConnected).toBe(true);
    expect(dialog.hasAttribute("inert")).toBe(false);
    expect(document.activeElement).toBe(guide);
    expect(table.closest("[hidden]")).not.toBeNull();
    engineTab.focus();
    await key("Enter");
    expect(table.closest("[hidden]")).toBeNull();
    expect(body.querySelector('p[lang="tr"]')?.textContent).toBe(language === "tr" ? i18n.t("cloneGuide.tr") : undefined);
    expect(engineTab.getAttribute("aria-current")).toBe("page");
    body.focus();
    const clone = Array.from(body.querySelectorAll("button")).find(
      (control) => control.textContent === i18n.t("uxvoices.sample"),
    );
    expect(clone).toBeDefined();
    await key("Tab");
    expect(document.activeElement).toBe(clone);
    await key("Tab");
    expect(document.activeElement).toBe(scroll);
    await key("Tab");
    const download = table.querySelector("button")!;
    expect(download.textContent).toBe(i18n.t("engineTable.download"));
    expect(document.activeElement).toBe(download);
    await key("Tab", true);
    expect(document.activeElement).toBe(scroll);
    await key("Tab", true);
    expect(document.activeElement).toBe(clone);
    await key("Tab", true);
    expect(document.activeElement).toBe(body);
    await key("Tab");
    expect(document.activeElement).toBe(clone);
    await key("Tab");
    expect(document.activeElement).toBe(scroll);
    await key("Tab");
    expect(document.activeElement).toBe(download);
    await key("Enter");
    const settings = document.querySelector('[role="dialog"] h3')!;
    expect(settings.textContent).toBe(i18n.t("prefs.sections.models"));
    const layer = settings.closest('[role="dialog"]')!.parentElement!;
    expect(layerIndex(layer)).toBeGreaterThan(layerIndex(scrim));
    expect(layer.contains(document.activeElement)).toBe(true);
    await key("Escape");
    expect(layer.isConnected).toBe(false);
    expect(dialog.isConnected).toBe(true);
    expect(document.activeElement).toBe(download);
    aboutTab.focus();
    await key("Enter");
    expect(aboutTab.getAttribute("aria-current")).toBe("page");
    await key("Tab");
    expect(document.activeElement).toBe(body);
    await key("Tab");
    const releases = dialog.querySelector(`a[href="${LINKS.releases}"]`);
    expect(document.activeElement).toBe(releases);
    await key("Tab");
    const launch = document.activeElement as HTMLButtonElement;
    expect(launch.textContent).toBe(i18n.t("prefs.reportProblem"));
    await key("Enter");
    const report = document.querySelector<HTMLFormElement>('form[role="dialog"]')!;
    expect(report.getAttribute("aria-label")).toBe(i18n.t("report.title"));
    const target = new URL(report.querySelector("a")!.href);
    expect(target.origin + target.pathname).toBe(LINKS.issues + "/new");
    expect(target.searchParams.get("template")).toBe("1-bug.yml");
    expect(target.searchParams.has("log")).toBe(false);
    expect(report.querySelectorAll('input[type="checkbox"]:checked')).toHaveLength(2);
    expect(dialog.contains(report)).toBe(false);
    expect(report.contains(document.activeElement)).toBe(true);
    await key("Escape");
    expect(report.isConnected).toBe(false);
    expect(dialog.isConnected).toBe(true);
    expect(document.activeElement).toBe(launch);
    await key("Tab", true);
    expect(document.activeElement).toBe(releases);
    await key("Tab", true);
    expect(document.activeElement).toBe(body);
    await key("Escape");
    expect(dialog.isConnected).toBe(false);
    expect(document.activeElement).toBe(more);
  });

  it("ready: touch and backdrop", async () => {
    await shell();
    const more = button(i18n.t("nav.more"));
    for (const exit of ["close", "backdrop"]) {
      await click(more, "touch");
      await click(button(`${i18n.t("help.title")} (${binding("help")})`), "touch");
      const { body, dialog, scrim, close } = help();
      await click(body.querySelector("p")!, "touch");
      expect(dialog.isConnected).toBe(true);
      await click(exit === "close" ? close : scrim, "touch");
      expect(dialog.isConnected).toBe(false);
      expect(document.activeElement).toBe(more);
    }
  });

  it("wide: mouse, scale and languages", async () => {
    vi.stubGlobal("innerWidth", 1440);
    vi.stubGlobal("innerHeight", 900);
    setUiScale(100);
    await shell();
    const trigger = button(`${i18n.t("help.title")} (${binding("help")})`);
    await click(trigger, "mouse");
    const { dialog, close, body, last, table } = help();
    await click(dialog.querySelectorAll<HTMLButtonElement>("nav button")[2], "mouse");
    close.focus();
    const original = i18n.getResource("fr", "t", "help.title");
    i18n.addResource("fr", "t", "help.title", original.repeat(20));
    try {
      for (const scale of [150, 100]) {
        await input(() => { setUiScale(scale); });
        expect(help().dialog).toBe(dialog);
      }
      vi.stubGlobal("innerHeight", 320);
      await input(() => { window.dispatchEvent(new Event("resize")); });
      for (const language of LANGS) {
        await act(async () => { await i18n.changeLanguage(language); });
        expect(help().table).toBe(table);
        expect(body.querySelector("p")!.textContent).toBe(i18n.t("help.intro"));
        await key("Tab", true);
        expect(document.activeElement).toBe(last);
        await key("Tab");
        expect(document.activeElement).toBe(close);
      }
      expect(navigator.clipboard.writeText).not.toHaveBeenCalled();
      // All other payment methods and the wallet instructions live on the localized page.
      expect(last.href).toContain("from=app&lang=");
      expect(body.querySelectorAll('[aria-labelledby="help-about-support"] a')).toHaveLength(3);
      expect(body.textContent).not.toContain("ERC20");
      await click(close, "mouse");
      expect(dialog.isConnected).toBe(false);
      expect(document.activeElement).toBe(trigger);
    } finally {
      i18n.addResource("fr", "t", "help.title", original);
    }
  });
});
