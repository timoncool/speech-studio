import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import { api } from "../src/lib/api";
import TalkPage from "../src/components/talk/TalkPage";
import messages from "../src/locales/additions/talkConnect.json";
import live from "../src/locales/additions/r34live.json";
import { setTalkPrefs, proposeProfile } from "../src/lib/talkPrefs";
import en from "../src/locales/en.json";
import { createInstance } from "i18next";
import { I18nextProvider } from "react-i18next";

let connected: boolean | null = false;
const session = { running: false, toggleMic: vi.fn(), relisten: vi.fn(), error: "" };
vi.mock("../src/lib/talkPrefs", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/talkPrefs")>(),
  setTalkPrefs: vi.fn(), proposeProfile: vi.fn(),
}));
vi.mock("../src/components/talk/useTalk", () => ({
  useTalk: () => ({
    ...session, agent: connected === null ? null : { agent_connected: connected },
    evidence: [], state: session.running ? "listening" : "off",
  }),
}));
vi.mock("../src/components/talk/TalkVisual", () => ({ default: () => null }));

const address = "http://127.0.0.1:39872/mcp";
const command = 'claude mcp add --transport http speech-studio "http://127.0.0.1:39872/mcp?profile=live"';
const clipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
const role = { id: "guide", name: "Guide", goal: "Explain the route", checks: [], notes: [], difficulty: 1, turns: 3, turns_taken: 0 };
const fetchRole = vi.fn<(url: string, init: RequestInit) => Promise<Response>>();
beforeEach(() => {
  fetchRole.mockReset().mockImplementation(async () => Response.json({ roles: [role], playing: null }));
  vi.stubGlobal("fetch", fetchRole);
});
afterEach(() => {
  connected = false;
  session.running = false;
  session.error = "";
  vi.useRealTimers();
  vi.clearAllMocks();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  if (clipboard) Object.defineProperty(navigator, "clipboard", clipboard);
  else Reflect.deleteProperty(navigator, "clipboard");
});

async function renderPage(writeText?: () => Promise<void>, url = address) {
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: writeText && { writeText } });
  vi.spyOn(api, "mcpUrl").mockReturnValue(url);
  const i18n = createInstance();
  await i18n.init({ lng: "en", resources: { en: { translation: { ...en, ...messages.en, ...live.en } } } });
  const page = () => <I18nextProvider i18n={i18n}><TalkPage /></I18nextProvider>;
  const mounted = await mount(page());
  const button = () => Array.from(mounted.container.querySelectorAll("button")).find(b => b.textContent === en.talk.copy);
  const trigger = () => Array.from(mounted.container.querySelectorAll("button")).find(b => b.textContent === live.en.r34live.connect);
  const toggle = () => act(() => trigger()!.click());
  return { ...mounted, button, page, trigger, toggle };
}

it("opens only on activation and returns focus from the command on Escape", async () => {
  const { container, trigger, button, toggle } = await renderPage();
  const opener = trigger()!;
  expect(opener.getAttribute("aria-expanded")).toBe("false");
  expect(container.textContent).not.toContain(messages.en.talkConnect.terminal);
  expect(container.querySelector("textarea")).toBeNull();
  expect(button()).toBeUndefined();
  expect(api.mcpUrl).not.toHaveBeenCalled();
  opener.focus();
  expect(document.activeElement).toBe(opener);
  act(() => {
    // happy-dom does not synthesize the native button click on Enter.
    if (opener.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))) opener.click();
  });
  expect(opener.getAttribute("aria-expanded")).toBe("true");
  const field = container.querySelector("textarea")!;
  expect(field.getAttribute("aria-label")).toBe(messages.en.talkConnect.command);
  expect(field.value).toBe(command);
  field.focus();
  act(() => { field.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })); });
  expect(document.activeElement).toBe(opener);
  expect(opener.getAttribute("aria-expanded")).toBe("false");
  expect(container.querySelector("textarea")).toBeNull();
  expect(button()).toBeUndefined();
  toggle();
  expect(button()).toBeDefined();
  toggle();
  expect(button()).toBeUndefined();
  expect(session.toggleMic).not.toHaveBeenCalled();
  expect(fetchRole).toHaveBeenCalledTimes(1);
});

it("distinguishes an unknown status from disconnection and keeps independent conversation controls", async () => {
  vi.useFakeTimers();
  connected = null;
  session.running = true;
  const { container, page, rerender, trigger, toggle } = await renderPage();
  const header = container.querySelector("header")!;
  const mic = container.querySelector(`button[aria-label="${en.talk.micOff}"]`)!;
  expect(mic).not.toBeNull();
  expect(header.textContent).toContain(live.en.r34live.checking);
  expect(header.textContent).not.toContain(en.talk.agentOff);
  expect(trigger()).toBeUndefined();
  await act(async () => { await vi.advanceTimersByTimeAsync(3000); });
  expect(header.textContent).toContain(live.en.r34live.unavailable);
  connected = true;
  await rerender(page());
  expect(header.textContent).toContain(en.talk.agentOn);
  expect(trigger()).toBeUndefined();
  connected = false;
  await rerender(page());
  expect(header.textContent).toContain(en.talk.agentOff);
  expect(container.textContent).toContain(en.talk.state_listening);
  toggle();
  expect(container.querySelector(`button[aria-label="${en.talk.micOff}"]`)).toBe(mic);
  expect(container.querySelector<HTMLInputElement>(`input[aria-label="${en.talk.typePlaceholder}"]`)?.disabled).toBe(false);
  session.error = "Input failed";
  await rerender(page());
  expect(container.querySelector('[role="alert"]')?.textContent).toContain(session.error);
  expect(session.toggleMic).not.toHaveBeenCalled();
  expect(session.relisten).not.toHaveBeenCalled();
  expect(setTalkPrefs).not.toHaveBeenCalled();
  expect(proposeProfile).not.toHaveBeenCalled();
  expect(fetchRole).toHaveBeenCalledTimes(1);
});

it("keeps one role picker in the Live header across connection changes and role selection", async () => {
  const { container, rerender, page, toggle } = await renderPage();
  const header = container.querySelector("header")!;
  const picker = header.querySelector<HTMLSelectElement>(`select[aria-label="${en.talk.role}"]`)!;
  expect(header.querySelector("h1")?.textContent).toContain(en.talk.title);
  expect(header.querySelector('[role="radiogroup"]')?.getAttribute("aria-label")).toBe(en.talk.style);
  expect(header.textContent).toContain(en.talk.agentOff);
  expect(picker.value).toBe("");
  expect(header.textContent).not.toContain(role.goal);
  connected = true;
  await rerender(page());
  expect(header.textContent).toContain(en.talk.agentOn);
  expect(fetchRole).toHaveBeenCalledTimes(1);
  fetchRole.mockResolvedValueOnce(Response.json({ playing: role }))
    .mockResolvedValueOnce(Response.json({ roles: [role], playing: role }));
  await act(async () => {
    picker.value = role.id;
    picker.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(JSON.parse(String(fetchRole.mock.calls[1][1].body))).toEqual({ id: role.id, lang: "en" });
  connected = false;
  await rerender(page());
  toggle();
  expect(container.querySelector("textarea")?.value).toBe(command);
  expect(container.querySelectorAll(`option[value="${role.id}"]`)).toHaveLength(1);
  expect(header.querySelector("select")).toBe(picker);
  expect(picker.value).toBe(role.id);
  expect(header.textContent).toContain(role.goal);
  expect(fetchRole).toHaveBeenCalledTimes(3);
});

it("copies the displayed live command once and waits for clipboard success", async () => {
  let finish!: () => void;
  const write = vi.fn(() => new Promise<void>(resolve => { finish = resolve; }));
  const { container, button, toggle } = await renderPage(write);
  toggle();
  expect(container.querySelector("textarea")?.value).toBe(command);
  act(() => { button()!.click(); button()!.click(); });
  expect(write).toHaveBeenCalledExactlyOnceWith(command);
  expect(container.textContent).not.toContain(en.agent.copied);
  await act(async () => finish());
  expect(container.textContent).toContain(en.agent.copied);
});

it.each(["http://localhost:0/mcp", "http://localhost:65536/mcp", "http://other:8000/mcp",
  "http://user:pass@localhost:8000/mcp", address + "?x", address + "#x", address + '" & echo bad',
  "http://localhost:8000/../mcp", "not a URL"])("rejects %s", async url => {
  const { container, button, toggle } = await renderPage(undefined, url);
  toggle();
  expect(container.textContent).toContain(messages.en.talkConnect.invalid);
  expect(container.querySelector("textarea")).toBeNull();
  expect(button()).toBeUndefined();
});

it.each(["missing", "denied"])("keeps the command selectable when clipboard is %s", async reason => {
  const { container, button, toggle } = await renderPage(reason === "missing" ? undefined : async () => { throw Error("denied"); });
  toggle();
  await act(async () => button()!.click());
  expect(container.textContent).toContain(messages.en.talkConnect.failed);
  expect(container.textContent).toContain(messages.en.talkConnect.manual);
  const field = container.querySelector("textarea")!;
  field.focus();
  expect(field.value.slice(field.selectionStart, field.selectionEnd)).toBe(command);
});

it("does not report a stale copy after the agent connects and disconnects", async () => {
  let finish!: () => void;
  const { container, button, rerender, page, toggle } = await renderPage(() => new Promise<void>(resolve => { finish = resolve; }));
  toggle();
  act(() => button()!.click());
  connected = true;
  await rerender(page());
  expect(button()).toBeUndefined();
  connected = false;
  await rerender(page());
  expect(button()).toBeUndefined();
  toggle();
  await act(async () => finish());
  expect(button()!.disabled).toBe(false);
  expect(container.textContent).not.toContain(en.agent.copied);
});
