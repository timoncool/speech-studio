import { act, useState } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { mount } from "../support/mounted";
import { api, SELECTION_CHANGED, type SetupStatus } from "../../src/lib/api";
import "../../src/lib/i18n";
import type { SpeechProfile } from "../../src/lib/speech";
import ModelSpeechProfile from "../../src/components/speech/ModelSpeechProfile";

vi.hoisted(() => vi.stubGlobal("fetch", vi.fn(async () => Response.json({ ok: true }))));
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const route_id = "r1-" + "a".repeat(64);
const release_id = "060acc8e5d9e5d16baf647c775dfe1a1438f5f35";
const initial = { route_id, session: {}, request: {} };
const pkg = {
  route_id, release_id, generation: "one", unitId: "fish_drama3_q4_experts_q8_backbone",
  installed: true, selected: true, busy: false, variant: "q4_k",
};

function status(change: Record<string, unknown> = {}) {
  const route = {
    route_id, profile_slug: "delta_drama", profile_stage: "tts", family: "fish_drama3",
    engine: "audio.cpp", model: "fish_drama3", task: "tts", mode: "offline",
    running: true, usable: true, selectable: true, backend: "cuda", planned_backend: "cuda",
    release_id, generation: "one", runningReleaseId: release_id, packages: [pkg],
    profile_params: { session: {}, request: {
      duration_sec: { type: "number", minimum: 0 }, postprocess_output: { type: "boolean" },
    } },
    ...change,
  };
  return { engine_capabilities: { schema: 1, routes: [route] } } as unknown as SetupStatus;
}

it("selects the saved route, edits request fields and reopens without losing inherited values", async () => {
  vi.spyOn(api, "setupStatus").mockResolvedValue(status());
  const save = vi.fn();
  function Editor() {
    const [value, setValue] = useState<SpeechProfile>(initial);
    return <ModelSpeechProfile value={value} onChange={next => {
      save(next);
      if (next) setValue(next);
    }} />;
  }
  const view = await mount(<Editor />);
  const select = view.container.querySelector("select")!;
  await act(async () => {
    select.value = "profile";
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(save).toHaveBeenLastCalledWith(initial);
  const input = view.container.querySelector<HTMLInputElement>('input[type="number"]')!;
  const edit = (value: string) => act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await edit("-1");
  expect(save).toHaveBeenCalledTimes(1);
  await edit("0");
  expect(save).toHaveBeenLastCalledWith({ ...initial, request: { duration_sec: 0 } });
  await edit("");
  expect(save).toHaveBeenLastCalledWith(initial);
  await edit("2.75");
  await act(async () => view.container.querySelector<HTMLInputElement>('input[type="checkbox"]')!.click());
  const saved = { ...initial, request: { duration_sec: 2.75, postprocess_output: true } };
  expect(save).toHaveBeenLastCalledWith(saved);
  await view.unmount();
  const reopened = await mount(<ModelSpeechProfile inherited value={saved} onChange={save} />);
  expect(reopened.container.querySelector<HTMLFieldSetElement>("fieldset[aria-label]")!.disabled).toBe(true);
  expect(reopened.container.querySelector<HTMLInputElement>('input[type="number"]')!.value).toBe("2.75");
  expect(reopened.container.querySelector<HTMLInputElement>('input[type="checkbox"]')!.checked).toBe(true);
});

it.each([
  { profile_stage: "live" }, { engine: "drama-rs" }, { mode: "streaming" }, { generation: "two" },
  { packages: [], release_id: null, selection_reason: "missing_release" }, { targets: [] },
  { packages: [{ ...pkg, unitId: "drama3" }] }, { runningReleaseId: "foreign" },
])("shows unavailability without changing saved parameters: %o", async change => {
  vi.spyOn(api, "setupStatus").mockResolvedValue(status(change));
  const save = vi.fn();
  const view = await mount(<ModelSpeechProfile value={initial} onChange={save} />);
  expect(view.container.querySelector("[role=status]")).not.toBeNull();
  expect(view.container.querySelector("input")).toBeNull();
  expect(save).not.toHaveBeenCalled();
});

it("discards a delayed probe after a card switch and restores the original choice on retry", async () => {
  const a = "t1-" + "a".repeat(64);
  const b = "t1-" + "b".repeat(64);
  const card = (targetId: string) => status({
    targets: [a, b].map(id => ({ targetId: id, backend: "cuda", kind: "gpu", state: "ready", reason: null })),
    requestedTargetId: targetId, plannedTargetId: targetId, runningTargetId: targetId, revision: targetId,
    packages: [{ ...pkg, targetId, revision: targetId }],
  });
  let finish!: (status: SetupStatus) => void;
  const pending = new Promise<SetupStatus>(resolve => { finish = resolve; });
  vi.spyOn(api, "setupStatus").mockReturnValueOnce(pending).mockResolvedValueOnce(card(b)).mockResolvedValue(card(a));
  const save = vi.fn();
  const view = await mount(<ModelSpeechProfile value={{ ...initial, targetId: a, request: { duration_sec: 3 } }} onChange={save} />);
  await act(async () => { window.dispatchEvent(new Event(SELECTION_CHANGED)); });
  await act(async () => finish(card(a)));
  expect(view.container.querySelector("[role=status]")).not.toBeNull();
  expect(view.container.querySelector("input")).toBeNull();
  await act(async () => { window.dispatchEvent(new Event(SELECTION_CHANGED)); });
  expect(view.container.querySelector<HTMLInputElement>('input[type="number"]')!.value).toBe("3");
  expect(save).not.toHaveBeenCalled();
});
