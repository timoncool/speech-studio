import { act, useState } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { mount } from "../support/mounted";
import { api, SELECTION_CHANGED, type SetupStatus } from "../../src/lib/api";
import "../../src/lib/i18n";
import { LivePlayer } from "../../src/lib/livePlayback";
import type { SpeechProfile } from "../../src/lib/speech";
import ModelSpeechProfile from "../../src/components/speech/ModelSpeechProfile";

vi.hoisted(() => vi.stubGlobal("fetch", vi.fn(async () => Response.json({ ok: true }))));

const target = (digit: string) => "t1-" + digit.repeat(64);
const route_id = "r1-" + "a".repeat(64);

function status(overrides: Record<string, unknown> = {}): SetupStatus {
  const route = {
    route_id, profile_slug: "delta_audio8", profile_stage: "tts", family: "audio8_tts",
    engine: "audio.cpp", model: "audio8", task: "tts", mode: "streaming", languages: ["en"],
    running: true, usable: true, selectable: true, backend: "cuda", planned_backend: "cuda",
    release_id: "one", generation: "g1", runningReleaseId: "one",
    packages: [{ route_id, release_id: "one", generation: "g1", unitId: "audio8",
      installed: true, selected: true, variant: "q8_0", busy: false }],
    profile_params: {
      session: { incremental_streaming: { type: "boolean" } },
      request: { stream_chunk_frames: { type: "integer", enum: [8] } },
    },
    ...overrides,
  };
  return { engine_capabilities: { schema: 1, routes: [route] } } as unknown as SetupStatus;
}

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function choose(field: HTMLSelectElement, value: string) {
  await act(async () => {
    field.value = value;
    field.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

it("keeps the session switch independent from chunk size across reopening and inheritance", async () => {
  vi.spyOn(api, "setupStatus").mockResolvedValue(status());
  const save = vi.fn();
  function Editor() {
    const [value, setValue] = useState<SpeechProfile>();
    return <ModelSpeechProfile lang="en" value={value} onChange={next => {
      setValue(next);
      save(next);
    }} />;
  }
  const view = await mount(<Editor />);
  await choose(view.container.querySelector("select")!, "profile");
  const fields = view.container.querySelectorAll<HTMLSelectElement>("fieldset[aria-label] select");
  expect(fields).toHaveLength(2);
  await choose(fields[1], "8");
  expect(save).toHaveBeenLastCalledWith({ route_id, session: {}, request: { stream_chunk_frames: 8 } });
  await choose(fields[0], "true");
  const saved = { route_id, session: { incremental_streaming: true }, request: { stream_chunk_frames: 8 } };
  expect(save).toHaveBeenLastCalledWith(saved);
  await view.unmount();
  const reopened = await mount(<ModelSpeechProfile inherited value={saved} onChange={save} />);
  const slot = reopened.container.querySelector<HTMLFieldSetElement>("fieldset[aria-label]")!;
  expect(slot.disabled).toBe(true);
  expect(slot.querySelector("select")!.value).toBe("true");
  await reopened.rerender(<ModelSpeechProfile value={saved} onChange={save} />);
  await choose(slot.querySelector("select")!, "false");
  expect(save).toHaveBeenLastCalledWith({ ...saved, session: { incremental_streaming: false } });
});

it.each([
  { profile_stage: "live" }, { runningReleaseId: "other" }, { generation: "other" },
  { targets: [] }, { running: false }, { packages: [] },
])("rejects incompatible or unavailable routes: %o", async change => {
  vi.spyOn(api, "setupStatus").mockResolvedValue(status(change));
  const save = vi.fn();
  const { container } = await mount(<ModelSpeechProfile value={{ route_id, session: {}, request: {} }} onChange={save} />);
  expect(container.querySelector("[role=status]")).not.toBeNull();
  expect(container.querySelector("fieldset[aria-label]")).toBeNull();
  expect(save).not.toHaveBeenCalled();
});

it("does not infer incremental support from codec chunks", async () => {
  vi.spyOn(api, "setupStatus").mockResolvedValue(status({
    profile_params: { session: {}, request: { stream_chunk_frames: { type: "integer", enum: [8] } } },
  }));
  const value = { route_id, session: {}, request: {} };
  const { container } = await mount(<ModelSpeechProfile value={value} onChange={vi.fn()} />);
  const slot = container.querySelector("fieldset[aria-label]")!;
  expect(slot.querySelector("[role=status]")?.textContent).toBeTruthy();
  expect(slot.querySelector('option[value="8"]')).not.toBeNull();
  expect(slot.querySelector('option[value="true"]')).toBeNull();
});

it("rejects a stale same-backend card, preserves the saved choice and retries", async () => {
  const cards = (id: string) => status({
    revision: id, requestedTargetId: id, plannedTargetId: id, runningTargetId: id,
    targets: [target("1"), target("2")].map(targetId => ({
      targetId, backend: "cuda", kind: "gpu", state: "ready", requiredBytes: 10, availableBytes: 20,
    })),
  });
  const setup = vi.spyOn(api, "setupStatus").mockResolvedValue(cards(target("1")));
  const save = vi.fn();
  const value = { route_id, targetId: target("1"), session: { incremental_streaming: true }, request: {} };
  const { container } = await mount(<ModelSpeechProfile value={value} onChange={save} />);
  const refresh = () => act(async () => { window.dispatchEvent(new Event(SELECTION_CHANGED)); });
  const field = () => container.querySelector<HTMLSelectElement>("fieldset[aria-label] select");
  expect(field()?.value).toBe("true");
  let finish!: (s: SetupStatus) => void;
  setup.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await refresh();
  expect(field()).toBeNull();
  setup.mockResolvedValueOnce(cards(target("2")));
  await refresh();
  await act(async () => { finish(cards(target("1"))); });
  expect(field()).toBeNull();
  expect(container.querySelector("[role=status]")).not.toBeNull();
  await refresh();
  expect(field()?.value).toBe("true");
  expect(save).not.toHaveBeenCalled();
});

it("does not schedule late PCM after interruption or after a failed end", () => {
  const context = vi.fn((): AudioContext => { throw new Error("unexpected playback"); });
  const player = new LivePlayer("book", context);
  const take = { project: "book", block: "line", attempt: 1 };
  const chunk = { ...take, kind: "chunk", sr: 44100, data: "AAAAPw==" } as const;
  player.handle({ ...take, kind: "start" });
  player.interrupt();
  player.handle(chunk);
  player.handle({ ...take, kind: "end", ok: false, first_ms: null });
  player.handle({ ...take, attempt: 2, kind: "start" });
  player.handle({ ...take, attempt: 2, kind: "end", ok: false, first_ms: null });
  player.handle({ ...chunk, attempt: 2 });
  expect(context).not.toHaveBeenCalled();
  expect(player.speaking).toBe(false);
  player.close();
});
