import "./support/initialLanguage";
import { act } from "react";
import { expect, it, vi } from "vitest";
import TalkControls from "../src/components/talk/TalkControls";
import { useTalk } from "../src/components/talk/useTalk";
import { mount } from "./support/mounted";

function WindowControls() {
  const talk = useTalk({ fed: false });
  return <TalkControls talk={talk} />;
}

it("keeps choices local until start and shows the server snapshot after refusal and reopen", async () => {
  vi.useFakeTimers();
  const closed = vi.fn();
  vi.stubGlobal("EventSource", class { close = closed; });
  vi.stubGlobal("AudioContext", class {});
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  const devices = Object.assign(new EventTarget(), { enumerateDevices: async () => [] });
  const added = vi.spyOn(devices, "addEventListener");
  const removed = vi.spyOn(devices, "removeEventListener");
  const prior = Object.getOwnPropertyDescriptor(navigator, "mediaDevices");
  Object.defineProperty(navigator, "mediaDevices", { configurable: true, value: devices });
  const row = { engine: "audio.cpp", mode: "streaming", model: "gigaam-v4-live", task: "asr",
    route_id: "live", reason: "not_running", packages: [], planned_backend: "cpu" };
  const routes = [row, { ...row, engine: "other", route_id: "other" },
    { ...row, mode: "offline", route_id: "file" }];
  const requests: unknown[] = [];
  let running = false;
  vi.stubGlobal("fetch", async (url: string, init?: RequestInit) => {
    if (url.includes("/setup/status")) return Response.json({ engine_capabilities: { schema: 1, routes } });
    if (url.endsWith("/listen/record/live")) return Response.json({
      running, lines: [], muted: false, live_profile: running ? {
        generation: 7, input: "default", asr: row, turn: "timer", lang: "ru", label: "GigaAM CPU",
      } : null,
    });
    if (url.endsWith("/speech/listen")) {
      requests.push(JSON.parse(String(init?.body)));
      return Response.json({ error: "bad_live_profile", detail: "backend_conflict" }, { status: 409 });
    }
    if (url.endsWith("/engine/capabilities")) return Response.json({ asr_label: "GigaAM" });
    if (url.endsWith("/record/devices")) return Response.json({ devices: [] });
    if (url.endsWith("/record/level")) return Response.json({ level: 0 });
    if (url.endsWith("/mcp/status")) return Response.json({ agent_connected: false });
    throw new Error(String(url));
  });
  try {
    const view = await mount(<WindowControls />);
    const trigger = view.container.querySelector<HTMLButtonElement>('button[aria-haspopup="dialog"]')!;
    const option = (id: string) => document.querySelector<HTMLOptionElement>(`[role="dialog"] option[value="${id}"]`)!;
    const change = async (value: string) => {
      const select = option(value).closest("select")!;
      await act(async () => {
        select.value = value;
        select.dispatchEvent(new Event("change", { bubbles: true }));
      });
    };
    await act(async () => trigger.click());
    expect(option("file").disabled).toBe(true);
    expect(option("other").disabled).toBe(true);
    expect(option("live").disabled).toBe(false);
    await change("live");
    await change("half_duplex");
    expect(requests).toHaveLength(0);
    running = true;
    await act(async () => { await vi.advanceTimersByTimeAsync(260); });
    await change("half_duplex");
    expect(requests).toEqual([{ generation: 7, live_profile: { input: "half_duplex" } }]);
    expect([...document.querySelectorAll('[role="dialog"] [role="alert"]')].map(el => el.textContent))
      .toContainEqual(expect.stringContaining("backend_conflict"));
    await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
    expect(document.activeElement).toBe(trigger);
    await act(async () => trigger.click());
    expect(document.querySelector('[role="status"]')?.textContent).toContain("GigaAM CPU");
    expect(option("live").selected).toBe(true);
    expect(option("half_duplex").selected).toBe(false);
    await view.unmount();
    expect(closed).toHaveBeenCalled();
    expect(removed.mock.calls).toEqual(added.mock.calls);
  } finally {
    if (prior) Object.defineProperty(navigator, "mediaDevices", prior);
    else Reflect.deleteProperty(navigator, "mediaDevices");
    vi.useRealTimers();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});
