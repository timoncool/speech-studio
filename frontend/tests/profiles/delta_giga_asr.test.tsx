import "../support/initialLanguage";
import { act } from "react";
import { expect, it, vi } from "vitest";
import { mount } from "../support/mounted";
import i18n from "../../src/lib/i18n";
import ListeningProfile from "../../src/components/listening/ListeningProfile";
import ProfileSlot from "../../src/components/ProfileSlot";
import { liveBinding } from "../../src/lib/liveModel";
import type { EngineRoute } from "../../src/lib/api";
import type { Start } from "../../src/lib/listen";
import type { ModelRoute } from "../../src/lib/modelRoutes";

function route(live: boolean): ModelRoute {
  const release_id = "442d9ac7b0e71f6db48ad8021600a51bf48509c8";
  const route_id = "r1-" + (live ? "a" : "b").repeat(64);
  return {
    route_id, release_id, generation: "g1", family: "gigaam_asr", engine: "audio.cpp", task: "asr",
    model: live ? "gigaam-v4-live" : "gigaam-v4", mode: live ? "streaming" : "offline",
    profile_slug: "delta_giga_asr", profile_stage: live ? "live" : "asr",
    requested_backend: "cpu", planned_backend: "cpu", backend: "cpu", running: true, usable: true,
    selectable: true, selection_reason: null, reason: null, identity_reason: null,
    actual_device: null, requested_device: null,
    packages: [{ route_id, release_id, generation: "g1", installed: true, selected: true, busy: false,
      unitId: "asr-gguf-gigaam-v4", variant: "q6_k", downloadBytes: 0, package: null,
      files: [{ fileId: "asr-gguf-gigaam-v4-weights", bytes: 198385536, missing: false }] }],
    profile_params: live ? {
      session: { "gigaam_asr.future_context_ms": { type: "integer", enum: [160, 320, 640] } },
      request: { endpoint_silence_ms: { type: "integer", minimum: 0, maximum: 10000 } },
    } : { session: {}, request: { audio_chunk_mode: { type: "string", enum: ["auto", "vad"] } } },
  };
}

async function choose(select: HTMLSelectElement, value: string) {
  await act(async () => {
    select.value = value;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

it("keeps the file mode through Listening, rejects a changed receipt and retries", async () => {
  const row = route(false);
  let value: Start = { engine: "", lang: "ru" };
  const render = () => <ListeningProfile value={value} onChange={next => { value = next; }}
    routes={{ rows: [row as EngineRoute & ModelRoute], legacy: [""], error: undefined, invalid: false,
      local: true, whisper: false, refresh: vi.fn() }} />;
  const view = await mount(render());
  await choose(view.container.querySelector("select")!, row.route_id);
  await view.rerender(render());
  const chunk = () => view.container.querySelector<HTMLOptionElement>('option[value="vad"]')!.parentElement as HTMLSelectElement;
  await choose(chunk(), "vad");
  await view.rerender(render());
  expect(value.profiles?.asr).toMatchObject({ route_id: row.route_id, session: {}, request: { audio_chunk_mode: "vad" } });
  expect(chunk().value).toBe("vad");
  row.generation = "changed";
  await view.rerender(render());
  expect(view.container.textContent).toContain(i18n.t("speech.engineUnavailable"));
  row.generation = "g1";
  await view.rerender(render());
  expect(chunk().value).toBe("vad");
  await choose(chunk(), "auto");
  expect(value.profiles?.asr?.request).toEqual({ audio_chunk_mode: "auto" });
});

it("passes only Live context and discards edits on cancellation or a changed card", async () => {
  const row = route(true);
  const change = vi.fn();
  const saved = { route_id: row.route_id, session: {}, request: {} };
  const render = () => <ProfileSlot binding={liveBinding([row], row)} allowed values={saved} onChange={change} />;
  const view = await mount(render());
  await choose(view.container.querySelector("select")!, "160");
  expect(change).toHaveBeenCalledWith({ ...saved, session: { "gigaam_asr.future_context_ms": 160 } });
  await view.rerender(null);
  await view.rerender(render());
  expect(view.container.querySelector("select")!.value).toBe("320");
  row.targets = ["one", "two"].map(targetId => ({ targetId, kind: "cpu", capability: "cpu", backend: "cpu",
    state: "ready", reason: null, requiredBytes: 1, availableBytes: 2 }));
  expect(liveBinding([row], row)).toBeNull();
  row.revision = row.packages[0].revision = "rev";
  row.plannedTargetId = row.requestedTargetId = row.packages[0].targetId = "one";
  expect(liveBinding([row], row)).not.toBeNull();
  row.plannedTargetId = row.requestedTargetId = "two";
  await view.rerender(render());
  expect(view.container.textContent).toContain(i18n.t("speech.engineUnavailable"));
  expect(change).toHaveBeenCalledTimes(1);
});
