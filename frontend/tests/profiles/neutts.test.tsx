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

const route_id = "r1-" + "b".repeat(64);
const initial: SpeechProfile = { route_id, session: {}, request: {} };
const languages = ["en", "de", "es", "fr", "it", "ja", "ko", "pt", "zh"];

function status(change: Record<string, unknown> = {}) {
  const route = {
    route_id, engine: "audio.cpp", family: "neutts_mini", model: "neutts_mini_q8_0",
    task: "tts", mode: "streaming", profile_slug: "neutts", profile_stage: "tts", languages,
    running: false, usable: false, selectable: false, selection_reason: "missing_release",
    release_id: null, generation: null, packages: [],
    profile_params: {
      session: { voice_cache_slots: { type: "integer", minimum: 0, maximum: Number.MAX_SAFE_INTEGER } },
      request: {
        language: { type: "string", enum: languages },
        voice_id: { type: "string", enum: [
          "amelia", "oscar", "jonas", "lucia", "camille", "wei", "lena", "felix", "carmen", "diego", "chloe",
          "louis", "giulia", "marco", "haruka", "kenji", "minji", "junho", "rafael", "beatriz", "mei", "hao",
        ] },
        text_chunk_mode: { type: "string", enum: ["default", "tag_aware", "japanese", "endline"] },
        text_chunk_size: { type: "integer", minimum: 32, maximum: 400 },
        seed: { type: "integer", minimum: 0, maximum: 4294967295 },
      },
    },
    ...change,
  };
  return { engine_capabilities: { schema: 1, routes: [route] } } as unknown as SetupStatus;
}

it("edits a saved draft without activating an unreleased package, then reopens inherited values", async () => {
  vi.spyOn(api, "setupStatus").mockResolvedValue(status());
  const save = vi.fn();
  function Editor() {
    const [value, setValue] = useState(initial);
    return <ModelSpeechProfile value={value} lang="fr" onChange={next => {
      save(next);
      if (next) setValue(next);
    }} />;
  }
  const view = await mount(<Editor />);
  const [route, voice, language, mode] = view.container.querySelectorAll("select");
  expect(route.selectedOptions[0].disabled).toBe(true);
  expect(voice.options).toHaveLength(23);
  expect(Array.from(language.options, o => o.value)).not.toContain("ru");
  const edit = (field: HTMLSelectElement, value: string) => act(async () => {
    field.value = value;
    field.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await edit(voice, "camille");
  await edit(language, "fr");
  await edit(mode, "endline");
  expect(save).toHaveBeenLastCalledWith({ ...initial, request: {
    voice_id: "camille", language: "fr", text_chunk_mode: "endline",
  } });
  await edit(voice, "");
  const cache = view.container.querySelector("input")!;
  await act(async () => {
    cache.value = "0";
    cache.dispatchEvent(new Event("focusout", { bubbles: true }));
  });
  const saved = { route_id, session: { voice_cache_slots: 0 }, request: { language: "fr", text_chunk_mode: "endline" } };
  expect(save).toHaveBeenLastCalledWith(saved);
  await view.unmount();
  const reopened = await mount(<ModelSpeechProfile inherited value={saved} onChange={save} />);
  expect(reopened.container.querySelector("input")!.value).toBe("0");
  expect(reopened.container.querySelectorAll("select")[2].value).toBe("fr");
  expect(reopened.container.querySelectorAll("select")[1].disabled).toBe(true);
});

it.each([{ profile_stage: "asr" }, { release_id: "other" }, { family: "audio8_tts" },
  { requestedTargetId: "foreign" }, { running: true }])("refuses a foreign or inconsistent draft %j", async change => {
  vi.spyOn(api, "setupStatus").mockResolvedValue(status(change));
  const save = vi.fn();
  const view = await mount(<ModelSpeechProfile value={initial} onChange={save} />);
  expect(view.container.querySelectorAll("select")).toHaveLength(1);
  expect(view.container.querySelector('[role="status"]')).not.toBeNull();
  expect(save).not.toHaveBeenCalled();
});

it("discards a late response after switching cards and retries without overwriting the saved voice", async () => {
  let finish!: (response: SetupStatus) => void;
  const pending = new Promise<SetupStatus>(resolve => { finish = resolve; });
  const targets = ["a", "b"].map(targetId => ({ targetId, backend: "cuda" }));
  vi.spyOn(api, "setupStatus").mockReturnValueOnce(pending)
    .mockResolvedValueOnce(status({ targets, requestedTargetId: "b" })).mockResolvedValue(status());
  const save = vi.fn();
  const value = { ...initial, request: { voice_id: "mei" } };
  const view = await mount(<ModelSpeechProfile value={value} onChange={save} />);
  await act(async () => { window.dispatchEvent(new Event(SELECTION_CHANGED)); });
  await act(async () => finish(status({ targets, requestedTargetId: "a" })));
  expect(view.container.querySelectorAll("select")).toHaveLength(1);
  await act(async () => { window.dispatchEvent(new Event(SELECTION_CHANGED)); });
  expect(view.container.querySelectorAll("select")[1].value).toBe("mei");
  await view.rerender(<ModelSpeechProfile value={value} lang="ru" onChange={save} />);
  expect(view.container.querySelectorAll("select")[1].disabled).toBe(true);
  expect(save).not.toHaveBeenCalled();
});
