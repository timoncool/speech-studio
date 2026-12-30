import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { mount } from "../support/mounted";
import { api, SELECTION_CHANGED, type SetupStatus } from "../../src/lib/api";
import "../../src/lib/i18n";
import ModelSpeechProfile from "../../src/components/speech/ModelSpeechProfile";

vi.hoisted(() => vi.stubGlobal("fetch", vi.fn(async () => Response.json({ ok: true }))));

const route_id = "r1-" + "a".repeat(64);
const release_id = "b7ee2e8c7459c3bea99da23e3d178125a7d1713c";
const value = { route_id, session: {}, request: {} };

function status(overrides: Record<string, unknown> = {}): SetupStatus {
  const route = {
    route_id, profile_slug: "delta_qwen", profile_stage: "tts", family: "qwen3_tts",
    engine: "audio.cpp", model: "qwen3-tts", task: "tts", mode: "streaming", languages: ["ru"],
    running: true, usable: true, selectable: true, backend: "cuda", planned_backend: "cuda",
    release_id, generation: "g1", runningReleaseId: release_id,
    packages: [{ route_id, release_id, generation: "g1", unitId: "qwen3-tts",
      installed: true, selected: true, variant: "q4_k_m", busy: false }],
    profile_params: { session: {}, request: {} },
    ...overrides,
  };
  return { engine_capabilities: { schema: 1, routes: [route] } } as unknown as SetupStatus;
}

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("reports missing string support through ProfileSlot without changing a saved selection", async () => {
  vi.spyOn(api, "setupStatus").mockResolvedValue(status());
  const save = vi.fn();
  const editor = <ModelSpeechProfile lang="ru" value={value} onChange={save} />;
  const view = await mount(editor);
  const slot = view.container.querySelector("fieldset[aria-label]")!;
  expect(slot.querySelector('[data-reason="missing_contract"]')?.textContent).toBeTruthy();
  expect(slot.querySelector("select")).toBeNull();
  await view.unmount();
  const reopened = await mount(editor);
  expect(reopened.container.querySelector('[data-reason="missing_contract"]')).not.toBeNull();
  expect(save).not.toHaveBeenCalled();
});

it.each([{ targets: [] }, { runningReleaseId: "foreign" }, { profile_stage: "live" },
  { packages: [] }, { generation: "g2" }, { running: false }])("rejects stale or foreign routes: %o", async change => {
  vi.spyOn(api, "setupStatus").mockResolvedValue(status(change));
  const save = vi.fn();
  const { container } = await mount(<ModelSpeechProfile value={value} onChange={save} />);
  expect(container.querySelector("fieldset[aria-label]")).toBeNull();
  expect(container.querySelector("[role=status]")?.textContent).toBeTruthy();
  expect(save).not.toHaveBeenCalled();
});

it("ignores a late reply after changing cards and preserves the original target on retry", async () => {
  const first = "t1-" + "1".repeat(64);
  const second = "t1-" + "2".repeat(64);
  const cards = (id: string) => status({
    requestedTargetId: id, plannedTargetId: id, runningTargetId: id, revision: id,
    targets: [first, second].map(targetId => ({
      targetId, kind: "gpu", backend: "cuda", state: "ready", requiredBytes: 10, availableBytes: 20,
    })),
  });
  const setup = vi.spyOn(api, "setupStatus").mockResolvedValue(cards(first));
  const save = vi.fn();
  const { container } = await mount(<ModelSpeechProfile value={{ ...value, targetId: first }} onChange={save} />);
  const slot = () => container.querySelector('[data-reason="missing_contract"]');
  const refresh = () => act(async () => { window.dispatchEvent(new Event(SELECTION_CHANGED)); });
  expect(slot()).not.toBeNull();
  let finish!: (reply: SetupStatus) => void;
  setup.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await refresh();
  expect(slot()).toBeNull();
  setup.mockResolvedValueOnce(cards(second));
  await refresh();
  await act(async () => { finish(cards(first)); });
  expect(slot()).toBeNull();
  await refresh();
  expect(slot()).not.toBeNull();
  expect(save).not.toHaveBeenCalled();
});
