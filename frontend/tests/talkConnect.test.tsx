import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import { api } from "../src/lib/api";
import TalkPage from "../src/components/talk/TalkPage";
import messages from "../src/locales/additions/talkConnect.json";
import en from "../src/locales/en.json";
import { createInstance } from "i18next";
import { I18nextProvider } from "react-i18next";

let connected = false;
vi.mock("../src/components/talk/useTalk", () => ({
  useTalk: () => ({ agent: { agent_connected: connected }, evidence: [], state: "off" }),
}));
vi.mock("../src/components/talk/RolePicker", () => ({ default: () => null }));
vi.mock("../src/components/talk/TalkVisual", () => ({ default: () => null }));
vi.mock("../src/components/talk/TalkControls", () => ({ default: () => null }));

const address = "http://127.0.0.1:39872/mcp";
const command = 'claude mcp add --transport http speech-studio "http://127.0.0.1:39872/mcp?profile=live"';
const clipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
afterEach(() => {
  connected = false;
  vi.restoreAllMocks();
  if (clipboard) Object.defineProperty(navigator, "clipboard", clipboard);
  else Reflect.deleteProperty(navigator, "clipboard");
});

async function renderPage(writeText?: () => Promise<void>, url = address) {
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: writeText && { writeText } });
  vi.spyOn(api, "mcpUrl").mockReturnValue(url);
  const i18n = createInstance();
  await i18n.init({ lng: "en", resources: { en: { translation: { ...en, ...messages.en } } } });
  const page = () => <I18nextProvider i18n={i18n}><TalkPage /></I18nextProvider>;
  const mounted = await mount(page());
  const button = () => Array.from(mounted.container.querySelectorAll("button")).find(b => b.textContent === en.talk.copy);
  return { ...mounted, button, page };
}

it("copies the displayed live command once and waits for clipboard success", async () => {
  let finish!: () => void;
  const write = vi.fn(() => new Promise<void>(resolve => { finish = resolve; }));
  const { container, button } = await renderPage(write);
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
  const { container, button } = await renderPage(undefined, url);
  expect(container.textContent).toContain(messages.en.talkConnect.invalid);
  expect(container.querySelector("textarea")).toBeNull();
  expect(button()).toBeUndefined();
});

it.each(["missing", "denied"])("keeps the command selectable when clipboard is %s", async reason => {
  const { container, button } = await renderPage(reason === "missing" ? undefined : async () => { throw Error("denied"); });
  await act(async () => button()!.click());
  expect(container.textContent).toContain(messages.en.talkConnect.failed);
  expect(container.textContent).toContain(messages.en.talkConnect.manual);
  const field = container.querySelector("textarea")!;
  field.focus();
  expect(field.value.slice(field.selectionStart, field.selectionEnd)).toBe(command);
});

it("does not report a stale copy after the agent connects and disconnects", async () => {
  let finish!: () => void;
  const { container, button, rerender, page } = await renderPage(() => new Promise<void>(resolve => { finish = resolve; }));
  act(() => button()!.click());
  connected = true;
  await rerender(page());
  expect(button()).toBeUndefined();
  connected = false;
  await rerender(page());
  await act(async () => finish());
  expect(button()!.disabled).toBe(false);
  expect(container.textContent).not.toContain(en.agent.copied);
});
