import { act } from "react";
import { expect, it, vi } from "vitest";
import { mount } from "../support/mounted";
import ProfileSlot from "../../src/components/ProfileSlot";
import { resolveProfile, type ModelRoute, type ProfileSelection } from "../../src/lib/modelRoutes";
import i18n from "../../src/lib/i18n";

function fixture(): ModelRoute {
  const route_id = "r1-" + "a".repeat(64);
  const model = "zonos3_mini_ptq";
  return {
    route_id, model, family: "zonos3", task: "tts", engine: "audio.cpp", mode: "streaming",
    profile_slug: "zonos_mini", profile_stage: "tts", running: true, usable: true, selectable: true,
    backend: "cpu", planned_backend: "cpu", requested_backend: "cpu", actual_device: null,
    requested_device: null, release_id: "test-mini", generation: "g1",
    identity_reason: null, reason: null, selection_reason: null,
    profile_params: { session: {}, request: { seed: { type: "integer", minimum: 0, maximum: 4294967295 } } },
    packages: [{
      route_id, unitId: model, release_id: "test-mini", generation: "g1", variant: "q4_0",
      installed: true, selected: true, busy: false, downloadBytes: 0, package: null,
      files: [663150624, 452325440, 45385728].map((bytes, i) => ({ fileId: String(i), bytes, missing: false })),
    }],
  };
}

const bind = (row: ModelRoute) => resolveProfile([row], row, row.packages[0], "tts");

it("mounts Mini through the registry, edits only this request and restores the saved seed after cancellation", async () => {
  const row = fixture();
  const binding = bind(row);
  expect(binding).not.toBeNull();
  const save = vi.fn();
  const saved = { route_id: row.route_id, session: {}, request: { seed: 42 } };
  const render = (values: ProfileSelection) => <ProfileSlot binding={binding} allowed values={values} onChange={save} />;
  const view = await mount(render(saved));
  const format = new Intl.NumberFormat(i18n.language).format;
  for (const bytes of [1160861792, 5583346368, 6744208160]) {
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
  row.runningReleaseId = "small";
  const view = await mount(render());
  expect(view.container.querySelector('[role="status"]')).not.toBeNull();
  row.runningReleaseId = row.release_id;
  row.task = "asr";
  expect(bind(row)).toBeNull();
  row.task = "tts";
  row.revision = "rev1";
  row.requestedTargetId = row.plannedTargetId = row.runningTargetId = "card-a";
  expect(bind(row)).toBeNull();
  row.targets = ["card-a", "card-b"].map(targetId => ({
    targetId, kind: "cpu", backend: "cpu", capability: "test", state: "ready",
    reason: null, requiredBytes: 8, availableBytes: 16,
  }));
  await view.rerender(render());
  expect(view.container.querySelector("input")?.value).toBe("42");
  row.plannedTargetId = "card-b";
  await view.rerender(render());
  expect(view.container.querySelector("input")).toBeNull();
  row.plannedTargetId = "card-a";
  await view.rerender(render());
  expect(view.container.querySelector("input")?.value).toBe("42");
});
