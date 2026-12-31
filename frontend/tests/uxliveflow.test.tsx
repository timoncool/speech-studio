import { act } from "react";
import { createInstance } from "i18next";
import { I18nextProvider } from "react-i18next";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import TalkPage from "../src/components/talk/TalkPage";
import TalkWidget from "../src/components/talk/TalkWidget";
import { talkApi } from "../src/lib/talk";
import en from "../src/locales/en.json";
import flow from "../src/locales/additions/uxliveflow.json";
import archive from "../src/locales/additions/talkArchive.json";

const labels = flow.en.uxliveflow;
const history = archive.en.talkArchive;
const session = {
  agent: { agent_connected: true }, state: "listening", running: true, muted: false,
  error: "", speaking: false, toggleMute: vi.fn(), toggleMic: vi.fn(), silence: vi.fn(),
  heard: [], evidence: [], turns: [{ who: "person", text: "Test turn" }],
};
vi.mock("../src/components/talk/useTalk", () => ({ useTalk: () => session }));

beforeEach(() => {
  Object.assign(session, { state: "listening", running: true, muted: false, speaking: false, error: "" });
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  vi.stubGlobal("fetch", vi.fn(async () => Response.json({ roles: [], playing: null })));
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.clearAllMocks();
  vi.unstubAllGlobals();
});

async function renderLive(widget: boolean) {
  const i18n = createInstance();
  await i18n.init({ lng: "en", resources: { en: { translation: { ...en, ...flow.en, ...archive.en } } } });
  const view = () => <I18nextProvider i18n={i18n}>{widget ? <TalkWidget /> : <TalkPage />}</I18nextProvider>;
  const { container, rerender } = await mount(view());
  const button = (name: string) => container.querySelector<HTMLButtonElement>(`button[aria-label="${name}"]`)!;
  const status = () => container.querySelector('[role="status"]')?.textContent;
  return { container, button, status, refresh: () => rerender(view()) };
}

it.each([false, true])("keeps live controls without canvas and prioritizes errors (widget=%s)", async widget => {
  const { container, button, status, refresh } = await renderLive(widget);
  if (widget) {
    expect(container.querySelector('[role="img"]')?.getAttribute("aria-label")).toBe(labels.unavailable);
    expect(button(en.talk.close)).not.toBeNull();
  } else expect(container.textContent).toContain(labels.unavailable);
  expect(status()).toBe(en.talk.state_listening);
  act(() => button(en.talk.mute).click());
  expect(session.toggleMute).toHaveBeenCalledOnce();
  Object.assign(session, { state: "muted", muted: true });
  await refresh();
  expect(status()).toBe(labels.muted);
  expect(button(en.talk.unmute).getAttribute("aria-pressed")).toBe("true");
  Object.assign(session, { state: "speaking", speaking: true, muted: false });
  await refresh();
  expect(status()).toBe(en.talk.state_speaking);
  act(() => button(en.talk.silence).click());
  expect(session.silence).toHaveBeenCalledOnce();
  session.error = "Device disconnected";
  await refresh();
  expect(container.querySelector('[role="alert"]')?.textContent).toContain(session.error);
  expect(container.textContent).not.toContain(en.talk.state_speaking);
  act(() => button(en.talk.micOff).click());
  expect(session.toggleMic).toHaveBeenCalledOnce();
  Object.assign(session, { state: "off", running: false, speaking: false, error: "" });
  await refresh();
  expect(status()).toBe(labels.off);
  expect(button(en.talk.micOn)).not.toBeNull();
});

it("keeps the selected role and conversation while visiting the archive and restores focus", async () => {
  const role = { id: "guide", name: "Guide", goal: "Explain", checks: [], notes: [], difficulty: 1, turns: 3, turns_taken: 0 };
  const request = vi.fn()
    .mockResolvedValueOnce(Response.json({ roles: [role], playing: null }))
    .mockResolvedValueOnce(Response.json({ playing: role }))
    .mockResolvedValueOnce(Response.json({ roles: [role], playing: role }));
  vi.stubGlobal("fetch", request);
  vi.spyOn(talkApi, "archive").mockResolvedValue([]);
  vi.spyOn(talkApi, "policy").mockResolvedValue({ revision: "1", retention: "keep" });
  const { container, button } = await renderLive(false);
  const picker = container.querySelector<HTMLSelectElement>(`header select[aria-label="${en.talk.role}"]`)!;
  await act(async () => {
    picker.value = role.id;
    picker.dispatchEvent(new Event("change", { bubbles: true }));
  });
  const opener = button(history.archive);
  await act(async () => opener.click());
  const aside = container.querySelector("aside")!;
  expect(aside.textContent).toContain(history.empty);
  expect(aside.textContent).not.toContain("Test turn");
  const details = aside.querySelector("details")!;
  expect(details.open).toBe(false);
  expect(details.querySelector("summary")?.textContent).toBe(history.policy);
  expect(details.textContent).toContain(history.note);
  const back = aside.querySelector("button")!;
  expect(back.textContent).toBe(labels.back);
  await act(async () => back.click());
  expect(document.activeElement).toBe(opener);
  expect(container.querySelector("header select")).toBe(picker);
  expect(picker.value).toBe(role.id);
  await act(async () => button(history.current).click());
  expect(container.querySelector("aside")?.textContent).toContain("Test turn");
  expect(session.toggleMic).not.toHaveBeenCalled();
  expect(request).toHaveBeenCalledTimes(3);
});
