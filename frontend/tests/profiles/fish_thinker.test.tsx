import "../support/initialLanguage";
import { act } from "react";
import { expect, it, vi } from "vitest";
import { mount } from "../support/mounted";
import i18n from "../../src/lib/i18n";
import ListeningProfile from "../../src/components/listening/ListeningProfile";
import ProfileSlot from "../../src/components/ProfileSlot";
import { liveAvailable } from "../../src/lib/liveModel";
import { profileRegistry, resolveProfile, selectProfile, type ModelRoute } from "../../src/lib/modelRoutes";
import type { EngineRoute } from "../../src/lib/api";
import type { Start } from "../../src/lib/listen";

function probe(): ModelRoute {
  const route_id = "r1-" + "a".repeat(64);
  const release_id = "foreign";
  return {
    route_id, release_id, generation: "g1", family: "fish_realtime", model: "fish_realtime_q8_0",
    engine: "audio.cpp", task: "asr", mode: "offline", profile_slug: "fish_thinker", profile_stage: "asr",
    requested_backend: "cpu", planned_backend: "cpu", backend: "cpu", running: true, usable: true,
    selectable: true, selection_reason: null, reason: null, identity_reason: null,
    actual_device: null, requested_device: null, profile_params: { session: {}, request: {} },
    packages: [{ route_id, release_id, generation: "g1", installed: true, selected: true, busy: false,
      unitId: "fish_realtime_q8_0", variant: "q8_0", downloadBytes: 0, package: null,
      files: [{ fileId: "weights", bytes: 38666361056, missing: false }] }],
  };
}

it("keeps the current Listening choice on rejection, cancellation and retry", async () => {
  const row = probe();
  row.selectable = false;
  row.selection_reason = "missing_release";
  const change = vi.fn();
  const refresh = vi.fn();
  const render = (value: Start) => <ListeningProfile value={value} onChange={change}
    routes={{ rows: [row as EngineRoute & ModelRoute], legacy: [""], unsupportedLanguage: false, error: undefined, invalid: false,
      local: true, whisper: false, refresh }} />;
  const initial: Start = { engine: "", lang: "auto" };
  const view = await mount(render(initial));
  const select = view.container.querySelector("select")!;
  expect(select.options[1].disabled).toBe(true);
  expect(select.options[1].textContent).toContain("missing_release");
  await act(async () => {
    select.value = row.route_id;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(change).not.toHaveBeenCalled();
  const saved = { ...initial, profiles: { asr: { route_id: row.route_id, request: { seed: 0 } } } };
  await view.rerender(render(saved));
  expect(view.container.textContent).toContain(i18n.t("speech.engineUnavailable"));
  await act(async () => view.container.querySelector<HTMLButtonElement>('[role="alert"] button')!.click());
  expect(refresh).toHaveBeenCalledOnce();
  await view.rerender(null);
  row.generation = "g2";
  await view.rerender(render(initial));
  expect(view.container.querySelector("select")!.value).toBe("");
  expect(change).not.toHaveBeenCalled();
});

it("rejects invalid request parameters and never sends prompts to package selection", async () => {
  const row = probe();
  const select = (request: Record<string, number | boolean | string>, session = {}) =>
    selectProfile(row, row.packages[0], { route_id: row.route_id, session, request });
  const fetch = vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("unexpected request"));
  try {
    await expect(select({ system_prompt: "auto", instruct: '{"tool_calls":[]}', enable_thinking: false,
      temperature: 0, top_p: 0.9, top_k: 0, seed: 4294967295, max_tokens: 2048 }))
      .rejects.toMatchObject({ code: "missing_release" });
    await expect(select({}, { instruct: "private" })).rejects.toMatchObject({ code: "invalid_parameter" });
    for (const [key, value] of Object.entries({ system_prompt: "bad\0text", instruct: false,
      enable_thinking: 1, temperature: 2.1, top_p: -1, top_k: 1.5, seed: 4294967296, max_tokens: 0,
      tool_calls: "[]", path: "private" })) {
      await expect(select({ [key]: value })).rejects.toMatchObject({ code: "invalid_parameter" });
    }
    expect(fetch).not.toHaveBeenCalled();
  } finally {
    fetch.mockRestore();
  }
});

it("never accepts an advertised release for file, streaming or voice", () => {
  const row = probe();
  expect(resolveProfile([row], row, row.packages[0], "asr")).toBeNull();
  row.profile_stage = "live";
  row.mode = "streaming";
  expect(liveAvailable(row)).toBe(false);
  row.task = row.profile_stage = "tts";
  expect(resolveProfile([row], row, row.packages[0], "tts")).toBeNull();
});

it("renders only the localized refusal even if a stale slot still has command-like text", async () => {
  const mod = profileRegistry("fish_thinker")!;
  const row = probe();
  const change = vi.fn();
  const request = { instruct: '{"tool_calls":[{"name":"open"}]} <a href="file:secret">link</a>' };
  const view = await mount(<ProfileSlot allowed={false} onChange={change}
    binding={{ Renderer: mod.Renderer, route_id: row.route_id, release_id: "foreign", stage: "asr", rules: row.profile_params }}
    values={{ route_id: row.route_id, session: {}, request }} />);
  expect(view.container.querySelector('[role="status"]')!.textContent).toBe(i18n.t("fishThinker.unavailable"));
  expect(view.container.querySelector("button, a, input, textarea")).toBeNull();
  expect(change).not.toHaveBeenCalled();
});
