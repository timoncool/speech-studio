import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import ListeningProfile from "../../src/components/listening/ListeningProfile";
import { useListeningRoutes } from "../../src/components/listening/engines";
import { api, type Capabilities, type EngineRoute } from "../../src/lib/api";
import type { Start } from "../../src/lib/listen";
import { mount } from "../support/mounted";

afterEach(() => { vi.restoreAllMocks(); });

function inventory(row: EngineRoute): Capabilities {
  return {
    device: "cpu", tts_quant: "", asr_model: "", asr_label: "", ffmpeg: true,
    languages: ["en"], voice_modes: [], asr_engines: ["whisper"],
    engine_capabilities: { schema: 1, routes: [row] },
  };
}

const unavailable: EngineRoute = {
  family: "cohere_asr2", model: "cohere_transcribe_2_nano_q8_0", mode: "offline",
  route_id: "candidate", task: "asr", planned_backend: "cpu", packages: [],
  selectable: false, selection_reason: "missing_release",
};

function Consumer({ value, change }: { value: Start; change: (next: Start) => void }) {
  const routes = useListeningRoutes(value);
  return <ListeningProfile value={value} onChange={change} routes={routes} />;
}

it("rejects an unavailable Cohere choice without changing the built-in recognizer", async () => {
  vi.spyOn(api, "capabilities").mockResolvedValue(inventory(unavailable));
  const change = vi.fn();
  const { container } = await mount(<Consumer value={{ engine: "whisper", lang: "en" }} change={change} />);
  const option = container.querySelector<HTMLOptionElement>('option[value="candidate"]')!;
  expect(option.disabled).toBe(true);
  const select = option.closest("select")!;
  expect(select.value).toBe("whisper");
  await act(async () => {
    select.value = option.value;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(change).not.toHaveBeenCalled();
});

it("does not mount controls for a stale release in the Listening profile slot", async () => {
  const row = {
    ...unavailable, engine: "audio.cpp", profile_slug: "delta_cohere", profile_stage: "asr",
    selectable: true, selection_reason: undefined, running: true, usable: true,
    backend: "cpu", release_id: "current", generation: "g1",
    profile_params: { session: {}, request: {} },
    packages: [{ installed: true, selected: true, route_id: unavailable.route_id,
      variant: "nano", release_id: "old", generation: "g1" }],
  };
  vi.spyOn(api, "capabilities").mockResolvedValue(inventory(row));
  const change = vi.fn();
  const value: Start = { engine: "", lang: "en", profiles: { asr: { route_id: row.route_id } } };
  const { container } = await mount(<Consumer value={value} change={change} />);
  expect(container.querySelector('[role="status"]')?.textContent).toBeTruthy();
  expect(container.querySelector("fieldset fieldset")).toBeNull();
  expect(change).not.toHaveBeenCalled();
});

it("keeps a saved selection on retry and ignores the old response after closing", async () => {
  const value: Start = { engine: "", lang: "en", profiles: { asr: {
    route_id: unavailable.route_id, targetId: "card-b",
  } } };
  let finish!: (caps: Capabilities) => void;
  const pending = new Promise<Capabilities>(resolve => { finish = resolve; });
  const read = vi.spyOn(api, "capabilities")
    .mockResolvedValueOnce(inventory(unavailable))
    .mockReturnValueOnce(pending)
    .mockResolvedValueOnce(inventory({ ...unavailable, selectable: true, selection_reason: undefined,
      plannedTargetId: "card-a", packages: [{ installed: true, selected: true }] }));
  const change = vi.fn();
  const first = await mount(<Consumer value={value} change={change} />);
  const retry = first.container.querySelector<HTMLButtonElement>('[role="alert"] button')!;
  await act(async () => retry.click());
  expect(read).toHaveBeenCalledTimes(2);
  await first.unmount();
  const reopened = await mount(<Consumer value={value} change={change} />);
  await act(async () => finish(inventory({ ...unavailable, selectable: true, selection_reason: undefined,
    plannedTargetId: "card-b", packages: [{ installed: true, selected: true }] })));
  expect(reopened.container.querySelector('[role="alert"]')).not.toBeNull();
  expect(reopened.container.querySelector("select")!.value).toBe("candidate");
  expect(change).not.toHaveBeenCalled();
});
