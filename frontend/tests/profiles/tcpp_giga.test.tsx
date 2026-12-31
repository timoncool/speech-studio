import "../support/initialLanguage";
import { act } from "react";
import { expect, it, vi } from "vitest";
import ListeningProfile from "../../src/components/listening/ListeningProfile";
import i18n from "../../src/lib/i18n";
import type { Start } from "../../src/lib/listen";
import { mount } from "../support/mounted";

function route(multilingual: boolean, target?: string) {
  const model = multilingual ? "gigaam-multilingual" : "gigaam-v4";
  const release_id = multilingual ? "900498822f139362454a97a487a9e9778ca57b01" : "442d9ac7b0e71f6db48ad8021600a51bf48509c8";
  const route_id = "r1-" + (multilingual ? "b" : "a").repeat(64);
  const targets = target ? ["card-a", "card-b"].map(targetId => ({
    targetId, kind: "gpu", backend: "cuda", state: "ready", capability: "asr",
    reason: null, requiredBytes: 100, availableBytes: 200,
  })) : undefined;
  const backend = target ? "cuda" : "cpu";
  return {
    engine: "audio.cpp", family: "gigaam_asr", model, task: "asr", mode: "offline",
    profile_slug: "delta_giga_asr", profile_stage: "asr", profile_params: { session: {}, request: {} },
    route_id, release_id, generation: "g1", running: true, usable: true, selectable: true,
    planned_backend: backend, backend, targets, requestedTargetId: target, plannedTargetId: target,
    runningTargetId: target, revision: "rev",
    packages: [{ route_id, release_id, unitId: `asr-gguf-${model}`, installed: true, selected: true,
      files: [{ fileId: `asr-gguf-${model}-weights`, missing: false, bytes: multilingual ? 465101952 : 198385536 }],
      generation: "g1", variant: multilingual ? "q4_k_m" : "q6_k", targetId: target, revision: "rev" }],
  };
}

async function change(select: HTMLSelectElement, value: string) {
  await act(async () => {
    select.value = value;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

it.each([false, true])("passes the explicit file route and language through ListeningProfile: %s", async multi => {
  const row = route(multi);
  const onChange = vi.fn<(next: Start) => void>();
  const routes = { rows: [row], legacy: ["" as const], unsupportedLanguage: false, invalid: false, error: undefined,
    whisper: false, local: true, refresh: vi.fn() };
  const render = (value: Start) => <ListeningProfile value={value} routes={routes} onChange={onChange} />;
  const { container, rerender } = await mount(render({ engine: "", lang: "ru" }));
  const select = (name: string) => container.querySelector<HTMLSelectElement>(`select[aria-label="${name}"]`)!;
  await change(select(i18n.t("listen.engine")), row.route_id);
  const chosen = onChange.mock.calls[0][0];
  expect(chosen).toEqual({ engine: "", lang: "ru", profiles: { asr: { route_id: row.route_id } } });
  await rerender(render(chosen));
  expect(container.textContent).toContain(i18n.t(multi ? "gigaProfile.multilingual" : "gigaProfile.v4"));
  await change(select(i18n.t("speech.lang")), "en");
  expect(onChange.mock.calls[1][0]).toEqual({ ...chosen, lang: "en" });
  row.packages[0].generation = "other";
  await rerender(render(chosen));
  expect(container.textContent).toContain(i18n.t("speech.engineUnavailable"));
  row.packages[0].generation = "g1";
  await rerender(render(chosen));
  expect(container.textContent).toContain(i18n.t(multi ? "gigaProfile.multilingual" : "gigaProfile.v4"));
});

it("keeps the selection while a stale running card is reported and then restored", async () => {
  const row = route(false, "card-a");
  const onChange = vi.fn<(next: Start) => void>();
  const routes = { rows: [row], legacy: ["" as const], unsupportedLanguage: false, invalid: false, error: undefined,
    whisper: false, local: true, refresh: vi.fn() };
  const render = (value: Start) => <ListeningProfile value={value} routes={routes} onChange={onChange} />;
  const { container, rerender } = await mount(render({ engine: "", lang: "en" }));
  await change(container.querySelector("select")!, row.route_id);
  const selected = onChange.mock.calls[0][0];
  expect(selected.profiles?.asr?.targetId).toBe("card-a");
  row.runningTargetId = "card-b";
  await rerender(render(selected));
  expect(container.textContent).toContain(i18n.t("speech.engineUnavailable"));
  row.runningTargetId = "card-a";
  await rerender(render(selected));
  expect(container.textContent).toContain(i18n.t("gigaProfile.v4"));
  expect(onChange).toHaveBeenCalledTimes(1);
});
