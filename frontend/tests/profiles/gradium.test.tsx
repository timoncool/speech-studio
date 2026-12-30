import { act, type ComponentProps } from "react";
import { expect, it, vi } from "vitest";
import ModelRouteSettings from "../../src/components/setup/ModelRouteSettings";
import i18n from "../../src/lib/i18n";
import { resolveProfile, selectProfile, type ModelRoute, type Package } from "../../src/lib/modelRoutes";
import { mount } from "../support/mounted";

function candidate(code: string, digit: string): ModelRoute {
  return {
    model: `gradium_phonon_${code}_q8_0`, route_id: "r1-" + digit.repeat(64),
    family: "gradium_phonon", engine: "audio.cpp", task: "tts", mode: "streaming",
    profile_slug: "gradium", profile_stage: "tts",
    requested_backend: null, planned_backend: null, backend: null, requested_device: null, actual_device: null,
    running: false, usable: false, selectable: false, selection_reason: "missing_release",
    release_id: null, generation: null, identity_reason: "missing_release", reason: "missing_release",
    languages: null, packages: [], profile_params: { session: {}, request: {} },
  };
}

it("inspects separate packs, clears the selection and retries without admitting a stale release", async () => {
  const small = candidate("31m_en", "1");
  const large = candidate("40m_en", "2");
  const multi = candidate("40m_multilingual", "3");
  const retry = vi.fn();
  type Props = ComponentProps<typeof ModelRouteSettings>;
  const screen = (routes: ModelRoute[]) => <ModelRouteSettings disabled={false} queuePanel={{ current: null }}
    setup={{ loadCatalogue: retry } as unknown as Props["setup"]}
    status={{ engine_capabilities: { schema: 1, routes } } as unknown as Props["status"]} />;
  const { container, rerender } = await mount(screen([small, large, multi, candidate("40m_ru", "4")]));
  const picker = container.querySelector<HTMLSelectElement>(`select[aria-label="${i18n.t("modelSettings.title")}"]`)!;
  const choose = (value: string) => act(async () => {
    picker.value = value;
    picker.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(picker.options).toHaveLength(4);
  await choose(small.route_id);
  expect(container.textContent).toContain(i18n.t("modelGradium.small"));
  await choose(large.route_id);
  expect(container.textContent).not.toContain(i18n.t("modelGradium.small"));
  expect(container.textContent).toContain(i18n.t("modelGradium.large"));
  expect(container.textContent).toContain(i18n.t("modelGradium.limits"));
  await choose("");
  expect(container.textContent).not.toContain(i18n.t("modelGradium.large"));
  await choose(multi.route_id);
  await act(async () => {
    Array.from(container.querySelectorAll("button")).find(b => b.textContent === i18n.t("url.retry"))!.click();
  });
  expect(retry).toHaveBeenCalledOnce();
  await rerender(screen([{ ...small, release_id: "foreign", selectable: true }, multi]));
  expect(picker.value).toBe(multi.route_id);
  expect(container.textContent).toContain(i18n.t("modelGradium.missing", { model: multi.model }));
  expect(picker.options).toHaveLength(2);
});

it("rejects a foreign package before submitting any device or profile plan", async () => {
  const route: ModelRoute = { ...candidate("40m_fr", "a"), profile_slug: "gradium", profile_stage: "tts" };
  const pkg: Package = {
    unitId: "pocket", release_id: "foreign", variant: "q8_0", generation: "a", installed: true,
    selected: true, busy: false, downloadBytes: 0, files: [], package: null,
  };
  expect(resolveProfile([route], route, pkg, "tts")).toBeNull();
  const values = { route_id: route.route_id, request: { frames_after_eos: -1, text_chunk_tokens: 50, seed: 4294967295 },
    session: { voice_state_cache_slots: 0 } };
  await expect(selectProfile(route, pkg, values))
    .rejects.toMatchObject({ code: "missing_release" });
  const invalid: Record<string, string | number>[] = [
    { noise_file: "x" }, { voice_embedding_file: "default" }, { seed: 4294967296 },
    { text_chunk_tokens: 0 }, { frames_after_eos: -2 }, { export_voice_state_file: "x" },
  ];
  for (const request of invalid) {
    await expect(selectProfile(route, pkg, { ...values, request: { ...values.request, ...request } }))
      .rejects.toMatchObject({ code: "invalid_parameter" });
  }
});
