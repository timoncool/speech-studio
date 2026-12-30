import { act } from "react";
import { expect, it, vi } from "vitest";
import { mount } from "../support/mounted";
import ProfileSlot from "../../src/components/ProfileSlot";
import ModelSpeechProfile from "../../src/components/speech/ModelSpeechProfile";
import { api, SELECTION_CHANGED, type SetupStatus } from "../../src/lib/api";
import { resolveProfile, selectProfile, type ModelRoute, type ProfileSelection } from "../../src/lib/modelRoutes";
import i18n from "../../src/lib/i18n";

function fixture(): ModelRoute {
  const route_id = "r1-" + "a".repeat(64);
  const model = "zonos3_small_q4_0";
  return {
    route_id, model, family: "zonos3_small", task: "tts", engine: "audio.cpp", mode: "streaming",
    profile_slug: "zonos_small", profile_stage: "tts", runningReleaseId: "test-small", running: true, usable: true, selectable: true,
    backend: "cpu", planned_backend: "cpu", requested_backend: "cpu", actual_device: null,
    requested_device: null, release_id: "test-small", generation: "g1",
    identity_reason: null, reason: null, selection_reason: null,
    profile_params: { session: {}, request: { seed: { type: "integer", minimum: 0, maximum: 4294967295 } } },
    packages: [{
      route_id, unitId: model, release_id: "test-small", generation: "g1", variant: "q4_0",
      installed: true, selected: true, busy: false, downloadBytes: 0, package: null,
      files: [35588743744, 510290176, 436806688, 2199903264].map((bytes, i) => ({
        fileId: String(i), role: ["backbone", "refcomp", "wave_encoder", "decoder"][i], bytes, missing: false,
      })),
    }],
  };
}

const bind = (row: ModelRoute) => resolveProfile([row], row, row.packages[0], "tts");

it("reopens the inherited speech profile and ignores a late probe after a device change", async () => {
  const row = fixture();
  row.profile_params.request.instruction = { type: "string", text: true, enum: [] };
  const status = (route: ModelRoute) => ({
    engine_capabilities: { schema: 1, routes: [route] },
  } as unknown as SetupStatus);
  let complete!: (reply: SetupStatus) => void;
  const pending = new Promise<SetupStatus>(resolve => { complete = resolve; });
  const probe = vi.spyOn(api, "setupStatus").mockResolvedValue(status(row));
  const save = vi.fn();
  const saved = { route_id: row.route_id, session: {}, request: { instruction: "soft" } };
  const render = (inherited: boolean) =>
    <ModelSpeechProfile inherited={inherited} value={saved} onChange={save} />;
  try {
    const view = await mount(render(true));
    const instruction = () => view.container.querySelector<HTMLInputElement>('input[type="text"]');
    expect(instruction()?.value).toBe("soft");
    expect(instruction()?.disabled).toBe(true);
    await view.rerender(render(false));
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(instruction(), "bright");
      instruction()!.dispatchEvent(new Event("input", { bubbles: true }));
    });
    expect(save).toHaveBeenCalledWith({ ...saved, request: { instruction: "bright" } });
    probe.mockReturnValueOnce(pending).mockResolvedValueOnce(status({ ...row, requestedTargetId: "missing" }));
    const refresh = () => act(async () => { window.dispatchEvent(new Event(SELECTION_CHANGED)); });
    await refresh();
    await refresh();
    await act(async () => { complete(status(row)); });
    expect(instruction()).toBeNull();
    expect(view.container.querySelector('[role="status"]')).not.toBeNull();
    await view.rerender(null);
    await view.rerender(render(false));
    expect(instruction()?.value).toBe("soft");
    expect(save).toHaveBeenCalledTimes(1);
  } finally {
    probe.mockRestore();
  }
});

it("mounts Small through the registry, edits only this request and restores the saved seed after cancellation", async () => {
  const row = fixture();
  const binding = bind(row);
  expect(binding).not.toBeNull();
  const save = vi.fn();
  const saved = { route_id: row.route_id, session: {}, request: { seed: 42 } };
  const render = (values: ProfileSelection) => <ProfileSlot binding={binding} allowed values={values} onChange={save} />;
  const view = await mount(render(saved));
  const format = new Intl.NumberFormat(i18n.language).format;
  for (const bytes of [38735743872, 68305587072]) {
    expect(view.container.textContent).toContain(format(bytes));
  }
  const input = () => view.container.querySelector("input")!;
  const edit = async (seed: string) => {
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input(), seed);
      input().dispatchEvent(new Event("input", { bubbles: true }));
    });
  };
  await edit("4294967296");
  expect(save).not.toHaveBeenCalled();
  await edit("73");
  expect(save).toHaveBeenCalledWith({ ...saved, request: { seed: 73 } });
  await view.rerender(render(save.mock.calls[0][0]));
  expect(input().value).toBe("73");
  await view.rerender(null);
  await view.rerender(render(saved));
  expect(input().value).toBe("42");
  await edit("0");
  expect(save).toHaveBeenLastCalledWith({ ...saved, request: { seed: 0 } });
});

it("rejects a foreign release, task or changed target and allows retry on the original card", async () => {
  const row = fixture();
  const saved = { route_id: row.route_id, session: {}, request: { seed: 42 } };
  const render = () => <ProfileSlot binding={bind(row)} allowed values={saved} onChange={vi.fn()} />;
  row.runningReleaseId = "foreign";
  const view = await mount(render());
  expect(view.container.querySelector('[role="status"]')).not.toBeNull();
  row.runningReleaseId = row.release_id;
  row.task = "asr";
  expect(bind(row)).toBeNull();
  row.task = "tts";
  row.revision = "rev1";
  row.requestedTargetId = row.plannedTargetId = row.runningTargetId = "card-a";
  expect(bind(row)).toBeNull();
  row.packages[0].revision = row.revision;
  row.packages[0].targetId = "card-a";
  row.targets = ["card-a", "card-b"].map(targetId => ({
    targetId, kind: "cpu", backend: "cpu", capability: "test", state: "ready",
    reason: null, requiredBytes: 8, availableBytes: 16,
  }));
  await view.rerender(render());
  expect(view.container.querySelector("input")?.value).toBe("42");
  row.targets[0].requiredBytes = null;
  expect(bind(row)).toBeNull();
  row.targets[0].requiredBytes = 17;
  expect(bind(row)).toBeNull();
  row.targets[0].requiredBytes = 8;
  row.plannedTargetId = "card-b";
  await view.rerender(render());
  expect(view.container.querySelector("input")).toBeNull();
  row.plannedTargetId = "card-a";
  await view.rerender(render());
  expect(view.container.querySelector("input")?.value).toBe("42");
});

it("keeps both packages distinct and rejects incomplete or Mini bindings", async () => {
  const first = fixture();
  const second = fixture();
  second.model = second.packages[0].unitId = "zonos3_small_q8_0";
  second.route_id = second.packages[0].route_id = "r1-" + "b".repeat(64);
  second.packages[0].variant = "q8_0";
  second.packages[0].files[0].bytes = 65158586944;
  second.profile_params.session.stream_chunk_frames = { type: "integer", minimum: 1, maximum: 64 };
  const resolve = () => resolveProfile([first, second], second, second.packages[0], "tts");
  const save = vi.fn();
  const values = { route_id: second.route_id, session: {}, request: {} };
  const view = await mount(<ProfileSlot binding={resolve()} allowed values={values} onChange={save} />);
  const input = view.container.querySelector("input")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "32");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  expect(save).toHaveBeenCalledWith({ ...values, session: { stream_chunk_frames: 32 } });
  second.packages[0].files[2].missing = true;
  expect(resolve()).toBeNull();
  second.packages[0].files[2].missing = false;
  second.model = second.packages[0].unitId = "zonos3_mini_ptq";
  expect(resolve()).toBeNull();
  expect(bind(first)).not.toBeNull();
});

it("only offers speaker labels on the offline route and excludes simultaneous pause tags", async () => {
  const row = fixture();
  row.task = row.profile_stage = "asr";
  row.profile_params.request = { speaker_labels: { type: "boolean" }, pauses: { type: "boolean" } };
  const resolve = () => resolveProfile([row], row, row.packages[0], "asr");
  expect(resolve()).toBeNull();
  row.mode = "offline";
  const save = vi.fn();
  const values = { route_id: row.route_id, session: {}, request: { pauses: true } };
  await expect(selectProfile(row, row.packages[0], {
    ...values, request: { pauses: true, speaker_labels: true },
  })).rejects.toMatchObject({ code: "invalid_parameter" });
  const view = await mount(<ProfileSlot binding={resolve()} allowed values={values} onChange={save} />);
  const labels = view.container.querySelector<HTMLInputElement>('input[name="speaker_labels"]')!;
  const pauses = view.container.querySelector<HTMLInputElement>('input[name="pauses"]')!;
  expect(labels.disabled).toBe(true);
  expect(pauses.checked).toBe(true);
  expect(pauses.disabled).toBe(false);
  await act(async () => pauses.click());
  expect(save).toHaveBeenCalledWith({ ...values, request: { pauses: false } });
  await view.rerender(<ProfileSlot binding={resolve()} allowed values={save.mock.calls[0][0]} onChange={save} />);
  expect(labels.disabled).toBe(false);
  await act(async () => labels.click());
  expect(save).toHaveBeenLastCalledWith({ ...values, request: { pauses: false, speaker_labels: true } });
  await view.rerender(<ProfileSlot binding={resolve()} allowed values={save.mock.calls[1][0]} onChange={save} />);
  expect(labels.checked).toBe(true);
  expect(pauses.disabled).toBe(true);
});
