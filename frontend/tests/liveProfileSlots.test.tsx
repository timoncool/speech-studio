import "./support/initialLanguage";
import { act } from "react";
import { expect, it, vi } from "vitest";
import TalkControls from "../src/components/talk/TalkControls";
import { useTalk } from "../src/components/talk/useTalk";
import { mount } from "./support/mounted";

function WindowControls() {
  const talk = useTalk({ fed: false });
  return <TalkControls talk={talk}>
    <output data-session={talk.active?.generation} data-running={talk.running} data-turn={talk.profile.turn} />
  </TalkControls>;
}

it("changes only turn, keeps access and ignores an apply response after hang-up", async () => {
  vi.useFakeTimers();
  vi.stubGlobal("EventSource", class { close() {} });
  vi.stubGlobal("AudioContext", class {});
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  const devices = Object.assign(new EventTarget(), { enumerateDevices: async () => [] });
  const prior = Object.getOwnPropertyDescriptor(navigator, "mediaDevices");
  Object.defineProperty(navigator, "mediaDevices", { configurable: true, value: devices });
  const asr = { route_id: "recognizer", task: "asr", model: "gigaam-v4-live", engine: "audio.cpp",
    mode: "streaming", planned_backend: "cpu", packages: [], reason: "not_running" };
  const cleanup = { ...asr, route_id: "cleaner", task: "live", model: "clean", profile_stage: "live",
    profile_slug: "reuse", reason: null, usable: true, running: true };
  const routes = [asr, cleanup];
  let active = { generation: 3, input: "half_duplex", input_id: "half_duplex", asr, cleanup,
    label: "GigaAM", lang: "ru", turn: "timer", turn_selection: "default" };
  const requests: unknown[] = [];
  const deletes: string[] = [];
  let resolveLate!: (response: Response) => void;
  const late = new Promise<Response>(resolve => { resolveLate = resolve; });
  vi.stubGlobal("fetch", async (url: string, init?: RequestInit) => {
    if (url.includes("/setup/status")) return Response.json({ engine_capabilities: { schema: 1, routes } });
    if (url.endsWith("/listen/record/live")) return Response.json({
      running: true, muted: true, lines: [], live_profile: active,
    });
    if (init?.method === "DELETE") {
      deletes.push(url);
      return Response.json({});
    }
    if (url.endsWith("/speech/listen")) {
      requests.push(JSON.parse(String(init?.body)));
      if (requests.length === 1) return Response.json({ error: "asr_switch_failed", detail: "busy" }, { status: 409 });
      if (requests.length > 2) return late;
      active = { ...active, generation: 4, turn_selection: "timer" };
      return Response.json({ live_profile: active });
    }
    if (url.endsWith("/engine/capabilities")) return Response.json({ asr_label: "GigaAM" });
    if (url.endsWith("/record/devices")) return Response.json({ devices: [] });
    if (url.endsWith("/record/level")) return Response.json({ level: 0 });
    if (url.endsWith("/mcp/status")) return Response.json({ agent_connected: false });
    throw new Error(url);
  });
  try {
    const view = await mount(<WindowControls />);
    await act(async () => { await vi.advanceTimersByTimeAsync(260); });
    const trigger = view.container.querySelector<HTMLButtonElement>('button[aria-haspopup="dialog"]')!;
    await act(async () => trigger.click());
    const option = (id: string) => document.querySelector<HTMLOptionElement>(`[role="dialog"] option[value="${id}"]`)!;
    const turn = option("timer").closest("select")!;
    const choose = async (value: string) => act(async () => {
      turn.value = value;
      turn.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(option("cleaner").disabled).toBe(true);
    await choose("timer");
    expect(requests).toEqual([{ generation: 3, live_profile: { turn: "timer" } }]);
    expect(turn.disabled).toBe(false);
    expect(turn.value).toBe("default");
    expect(document.querySelector('[role="alert"]')?.textContent).toBeTruthy();
    await choose("timer");
    expect(turn.value).toBe("timer");
    expect(option("recognizer").selected).toBe(true);
    expect(option("cleaner").selected).toBe(true);
    expect(option("half_duplex").selected).toBe(true);
    const mute = view.container.querySelector<HTMLButtonElement>('button[aria-pressed="true"]')!;
    expect(mute).toBeTruthy();
    await choose("default");
    expect(turn.disabled).toBe(true);
    await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
    expect(document.activeElement).toBe(trigger);
    const hangUp = view.container.querySelector<HTMLButtonElement>("button:has(.lucide-x)")!;
    await act(async () => hangUp.click());
    await act(async () => resolveLate(Response.json({ live_profile: { ...active, generation: 5 } })));
    expect(deletes.map(url => url.split("/").at(-1))).toEqual(["say", "listen"]);
    expect(requests).toEqual([
      { generation: 3, live_profile: { turn: "timer" } },
      { generation: 3, live_profile: { turn: "timer" } },
      { generation: 4, live_profile: { turn: "default" } },
    ]);
    const state = view.container.querySelector("output")!.dataset;
    expect(state.running).toBe("false");
    expect(state.session).toBeUndefined();
    expect(state.turn).toBe("timer");
    await view.unmount();
  } finally {
    if (prior) Object.defineProperty(navigator, "mediaDevices", prior);
    else Reflect.deleteProperty(navigator, "mediaDevices");
    vi.useRealTimers();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});
