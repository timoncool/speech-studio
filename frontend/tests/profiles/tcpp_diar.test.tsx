import "../support/initialLanguage";
import { act, useState } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { mount } from "../support/mounted";
import ListeningProfile from "../../src/components/listening/ListeningProfile";
import { useListeningRoutes } from "../../src/components/listening/engines";
import { api, type Capabilities } from "../../src/lib/api";
import type { Start } from "../../src/lib/listen";
import i18n from "../../src/lib/i18n";

const route_id = "r1-" + "a".repeat(64);
const revision = "catalog-test-revision";
const first = "t1-" + "1".repeat(64);
const second = "t1-" + "2".repeat(64);

function inventory(target?: string, release = revision): Capabilities {
  const row = {
    route_id, engine: "audio.cpp", family: "nemotron_3_diar", model: "nemotron_3_diar_q8_0",
    task: "diar", mode: "offline", profile_slug: "delta_nemo_diar", profile_stage: "asr",
    selectable: true, running: true, usable: true, backend: "cuda", planned_backend: "cuda",
    generation: "g1", selectedReleaseId: revision, release_id: release, profile_params: {
      session: {
        latency_profile: { type: "string", enum: ["very_high", "low", "very_low", "ultra_low", "asr_la0", "asr_la3", "asr_la6", "asr_la13"] },
        graph_arena_mb: { type: "integer", minimum: 1, maximum: 2147483647 },
        weight_context_mb: { type: "integer", minimum: 1, maximum: 2147483647 },
        pre_encode_block_frames: { type: "integer", minimum: 0, maximum: 2147483647 },
      },
      request: { speaker_threshold: { type: "number", minimum: 0, maximum: 1 } },
    },
    packages: [{ route_id, selected: true, installed: true, generation: "g1", release_id: release,
      unitId: "nemotron_3_diar_q8_0", variant: "q8_0", targetId: target, revision: target && "v1" }],
    ...(target && {
      revision: "v1", plannedTargetId: target, requestedTargetId: target, runningTargetId: target,
      targets: [first, second].map(targetId => ({
        targetId, kind: "gpu", backend: "cuda", state: "ready", requiredBytes: 10, availableBytes: 20,
      })),
    }),
  };
  return {
    device: "cpu", tts_quant: "", asr_model: "", asr_label: "", ffmpeg: true, languages: ["en"],
    voice_modes: [], asr_engines: ["whisper"], engine_capabilities: { schema: 1, routes: [row] },
  };
}

function Consumer({ changed, initial }: { changed: (value: Start) => void; initial: Start }) {
  const [value, setValue] = useState(initial);
  const routes = useListeningRoutes(value);
  return <ListeningProfile value={value} routes={routes} onChange={next => {
    setValue(next);
    changed(next);
  }} />;
}

async function choose(container: HTMLElement, id: string) {
  const select = container.querySelector<HTMLSelectElement>(`select[aria-label="${i18n.t("modelAsr.diar")}"]`)!;
  await act(async () => {
    select.value = id;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

afterEach(() => { vi.restoreAllMocks(); });

it.each([undefined, first, second])("selects and clears only diarization on %s", async target => {
  vi.spyOn(api, "capabilities").mockResolvedValue(inventory(target));
  const changed = vi.fn();
  const initial: Start = { engine: "whisper", lang: "en" };
  const { container } = await mount(<Consumer initial={initial} changed={changed} />);
  await choose(container, route_id);
  expect(changed).toHaveBeenLastCalledWith({ ...initial, profiles: { diar: { route_id, targetId: target } } });
  expect(container.textContent).toContain(i18n.t("nemoDiar.scope"));
  await choose(container, "");
  expect(changed).toHaveBeenLastCalledWith({ ...initial, profiles: undefined });
  expect(container.textContent).not.toContain(i18n.t("nemoDiar.scope"));
  await choose(container, route_id);
  expect(container.textContent).toContain(i18n.t("nemoDiar.scope"));
});

it("preserves the saved target across a device change and retries the inventory", async () => {
  vi.spyOn(api, "capabilities").mockResolvedValueOnce(inventory(second)).mockResolvedValue(inventory(first));
  const changed = vi.fn();
  const initial: Start = { engine: "whisper", lang: "en", profiles: { diar: { route_id, targetId: first } } };
  const { container } = await mount(<Consumer initial={initial} changed={changed} />);
  const alert = container.querySelector('[role="alert"]')!;
  expect(alert.textContent).toContain(i18n.t("modelAsr.missing"));
  await act(async () => alert.querySelector("button")!.click());
  expect(container.querySelector('[role="alert"]')).toBeNull();
  expect(container.textContent).toContain(i18n.t("nemoDiar.scope"));
  expect(changed).not.toHaveBeenCalled();
});

it("does not present a foreign release as the Nemotron profile", async () => {
  vi.spyOn(api, "capabilities").mockResolvedValue(inventory(first, "foreign"));
  const initial: Start = { engine: "whisper", lang: "en", profiles: { diar: { route_id, targetId: first } } };
  const { container } = await mount(<Consumer initial={initial} changed={vi.fn()} />);
  expect(container.querySelector('[role="alert"]')?.textContent).toContain(i18n.t("speech.engineUnavailable"));
  expect(container.textContent).not.toContain(i18n.t("nemoDiar.scope"));
});

it("ignores the cancelled inventory request after reopening with another card", async () => {
  let complete!: (caps: Capabilities) => void;
  const pending = new Promise<Capabilities>(resolve => { complete = resolve; });
  vi.spyOn(api, "capabilities").mockReturnValueOnce(pending).mockResolvedValue(inventory(second));
  const changed = vi.fn();
  const initial: Start = { engine: "whisper", lang: "en", profiles: { diar: { route_id, targetId: second } } };
  const { container, rerender } = await mount(<Consumer key={first} initial={initial} changed={changed} />);
  await rerender(<Consumer key={second} initial={initial} changed={changed} />);
  await act(async () => { complete(inventory(first)); });
  expect(container.querySelector('[role="alert"]')).toBeNull();
  expect(container.textContent).toContain(i18n.t("nemoDiar.scope"));
  expect(changed).not.toHaveBeenCalled();
});
