import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import MicIndicator from "../src/components/shell/MicIndicator";
import VoiceRecorder from "../src/components/voices/VoiceRecorder";
import { WINDOW_ID } from "../src/lib/api";
import { followJob } from "../src/lib/followJob";
import { mount } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key } }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock("../src/lib/person", () => ({ byPerson: () => true, PERSON_ONLY: {} }));
vi.mock("../src/lib/cloudConsent", () => ({ askCloneTerms: async () => true }));
vi.mock("../src/lib/followJob", () => ({ followJob: vi.fn() }));

const recorded = vi.fn();
const close = vi.fn();
const recorder = (clean: boolean) => <VoiceRecorder clean={clean} onRecorded={recorded} onClose={close} />;
const voice = (session_id?: string) => ({ on: true, what: "voice", seconds: 62, muted: false, session_id });
const saved = { name: "Anna", job_id: "abc012345def" };
const stops: unknown[] = [];
const state = vi.fn<() => Promise<Response>>();
const start = vi.fn<() => Promise<Response>>();
const stop = vi.fn<() => Promise<Response>>();
const paths: string[] = [];
const marks = new Set<string | null>();

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  state.mockResolvedValueOnce(Response.json(voice("A")));
  start.mockImplementation(async () => Response.json({ ok: true, name: "Anna", session_id: "A" }));
  stop.mockImplementation(async () => Response.json(saved));
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    const path = new URL(url, window.location.href).pathname;
    paths.push(path);
    marks.add(new Headers(init.headers).get("x-speech-window"));
    switch (path) {
      case "/record/devices": return Response.json({ devices: ["virtual"] });
      case "/record/level": return Response.json({ level: 0.1 });
      case "/mic/state": return state();
      case "/record/start": return start();
      case "/record/stop":
        stops.push(JSON.parse(String(init.body)));
        return stop();
      case "/record/test/stop": return Response.json({});
      default: throw new Error(path);
    }
  });
});

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.resetAllMocks();
  stops.length = paths.length = 0;
  marks.clear();
});

async function click(container: HTMLElement, key: string) {
  const button = Array.from(container.querySelectorAll("button")).find(b => b.textContent === key)!;
  await act(async () => { button.click(); button.click(); });
}

const tick = () => act(async () => { await vi.advanceTimersByTimeAsync(1000); });

it("keeps A's stop bound to A across a retry and sends B with current processing settings", async () => {
  stop.mockResolvedValueOnce(Response.json({ error: "record_failed", detail: "expired" }, { status: 400 }));
  const view = await mount(recorder(true));
  await click(view.container, "voices.recordStart");
  await click(view.container, "voices.recordStop");
  expect(recorded).not.toHaveBeenCalled();
  start.mockResolvedValueOnce(Response.json({ ok: true, name: "Anna", session_id: "B" }));
  await click(view.container, "voices.recordStart");
  await view.rerender(recorder(false));
  await click(view.container, "voices.recordStop");
  expect(stops).toEqual([
    { session_id: "A", clean: true, transcribe: true },
    { session_id: "B", clean: false, transcribe: true },
  ]);
  expect(recorded.mock.calls).toEqual([["Anna"]]);
  expect(followJob).toHaveBeenCalledWith(saved.job_id, "voice_transcript");
  expect(marks).toEqual(new Set([WINDOW_ID]));
});

it("never offers an unscoped stop for a malformed start", async () => {
  start.mockResolvedValueOnce(Response.json({ ok: true, name: "Anna" }));
  const { container } = await mount(recorder(true));
  await click(container, "voices.recordStart");
  expect(container.querySelector('[role="alert"]')?.textContent).toContain("voices.recordUnidentified");
  expect(container.textContent).not.toContain("voices.recordStop");
  expect(stops).toEqual([]);
});

it("keeps late completion out of the reopened dialog", async () => {
  let finish!: (value: Response) => void;
  stop.mockReturnValueOnce(new Promise<Response>(resolve => { finish = resolve; }));
  const view = await mount(recorder(true));
  await click(view.container, "voices.recordStart");
  await click(view.container, "voices.recordStop");
  await view.rerender(null);
  start.mockResolvedValueOnce(Response.json({ ok: true, session_id: "B" }));
  await view.rerender(recorder(false));
  await click(view.container, "voices.recordStart");
  await act(async () => finish(Response.json(saved)));
  expect(recorded).not.toHaveBeenCalled();
  expect(close).not.toHaveBeenCalled();
  await click(view.container, "voices.recordStop");
  expect(stops[1]).toEqual({ session_id: "B", clean: false, transcribe: true });
});

it("releases the active session without processing when leaving the dialog", async () => {
  const dialog = await mount(recorder(true));
  await click(dialog.container, "voices.recordStart");
  await dialog.unmount();
  expect(stops).toEqual([{ session_id: "A", clean: false, transcribe: false }]);
  expect(marks).toEqual(new Set([WINDOW_ID]));
});

it("can stop from the owner indicator, ignoring older polls and stop replies", async () => {
  const { container } = await mount(<MicIndicator />);
  expect(container.textContent).toContain("mic.what_voice 1:02");
  let finish!: (value: Response) => void;
  let stale!: (value: Response) => void;
  stop.mockReturnValueOnce(new Promise<Response>(resolve => { finish = resolve; }));
  await click(container, "");
  state.mockReturnValueOnce(new Promise<Response>(resolve => { stale = resolve; }))
    .mockResolvedValueOnce(Response.json(voice("B")));
  await tick();
  await tick();
  await act(async () => {
    stale(Response.json(voice("A")));
    finish(Response.json({ error: "record_failed", detail: "expired" }, { status: 400 }));
  });
  await click(container, "");
  expect(stops).toEqual([{ session_id: "A", transcribe: true }, { session_id: "B", transcribe: true }]);
  expect(marks).toEqual(new Set([WINDOW_ID]));
});

it("shows a foreign recording without control and switches to the test endpoint", async () => {
  state.mockReset().mockResolvedValueOnce(Response.json(voice()))
    .mockResolvedValueOnce(Response.json({ ...voice(), what: "test" }))
    .mockResolvedValueOnce(Response.json({ on: false }));
  const { container } = await mount(<MicIndicator />);
  expect(container.textContent).toContain("mic.what_voice");
  expect(container.querySelector("button")!.disabled).toBe(true);
  await click(container, "");
  await tick();
  await click(container, "");
  expect(paths).toContain("/record/test/stop");
  expect(stops).toEqual([]);
  await tick();
  expect(container.textContent).toBe("");
});
