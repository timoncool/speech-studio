import { act, useState } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import { api, SELECTION_CHANGED, type SetupStatus } from "../src/lib/api";
import "../src/lib/i18n";
import type { SpeechProfile } from "../src/lib/speech";
import ModelSpeechProfile from "../src/components/speech/ModelSpeechProfile";

vi.hoisted(() => vi.stubGlobal("fetch", vi.fn(async () => Response.json({ ok: true }))));

const route = {
  route_id: "speech", profile_slug: "delta_audio8", profile_stage: "tts",
  engine: "audio.cpp", model: "audio8", task: "tts", mode: "streaming", languages: ["en"],
  running: true, usable: true, selectable: true, backend: "cpu", planned_backend: "cpu",
  release_id: "one", generation: "g1", runningReleaseId: "one",
  packages: [{ route_id: "speech", release_id: "one", generation: "g1", unitId: "audio8",
    installed: true, selected: true, variant: "q8_0", busy: false }],
  profile_params: {
    session: { incremental_streaming: { type: "boolean" } },
    request: { seed: { type: "integer", minimum: 0, maximum: 100 },
      stream_chunk_frames: { type: "integer", enum: [8] }, weights: { type: "boolean" } },
  },
};
const status = (row: typeof route) => ({ engine_capabilities: { schema: 1, routes: [row] } } as unknown as SetupStatus);
const initial = { route_id: "speech", session: {}, request: {} };

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function change(field: HTMLInputElement | HTMLSelectElement, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field), "value")!.set!.call(field, value);
    field.dispatchEvent(new Event(field instanceof HTMLInputElement ? "input" : "change", { bubbles: true }));
  });
}

it("edits only advertised session and request fields and clears the profile explicitly", async () => {
  vi.spyOn(api, "setupStatus").mockResolvedValue(status(route));
  const saved = vi.fn();
  function Editor() {
    const [profile, setProfile] = useState<SpeechProfile>();
    return <ModelSpeechProfile lang="en" value={profile} onChange={next => {
      saved(next);
      setProfile(next);
    }} />;
  }
  const { container } = await mount(<Editor />);
  const picker = container.querySelector("select")!;
  await change(picker, "profile");
  expect(saved).toHaveBeenLastCalledWith(initial);
  const slot = container.querySelector("fieldset[aria-label]")!;
  const selects = slot.querySelectorAll("select");
  expect(selects).toHaveLength(2);
  await change(selects[0], "false");
  await change(selects[1], "8");
  await change(slot.querySelector("input")!, "42");
  expect(saved).toHaveBeenLastCalledWith({ ...initial, session: { incremental_streaming: false },
    request: { stream_chunk_frames: 8, seed: 42 } });
  await change(selects[0], "");
  expect(saved).toHaveBeenLastCalledWith({ ...initial, request: { stream_chunk_frames: 8, seed: 42 } });
  await change(picker, "");
  expect(saved).toHaveBeenLastCalledWith(undefined);
});

it.each([{ generation: "g2" }, { profile_slug: "unknown" }, { profile_stage: "live" }, { usable: false }])(
  "disables inherited controls and drops stale bindings on %o", async change => {
    const setup = vi.spyOn(api, "setupStatus").mockResolvedValue(status(route));
    const saved = vi.fn();
    const { container } = await mount(<ModelSpeechProfile inherited value={initial} onChange={saved} />);
    expect(container.querySelector<HTMLFieldSetElement>("fieldset[aria-label]")?.disabled).toBe(true);
    setup.mockResolvedValue(status({ ...route, ...change }));
    await act(async () => { window.dispatchEvent(new Event(SELECTION_CHANGED)); });
    expect(container.querySelector("input")).toBeNull();
    expect(container.querySelector("[role=status]")).not.toBeNull();
    expect(saved).not.toHaveBeenCalled();
  },
);
