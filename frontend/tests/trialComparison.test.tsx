// @vitest-environment happy-dom
import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import type { Trial } from "../src/components/voices/transferDraft";
import { mount } from "./support/mounted";

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function setup(count: number) {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const requests: { ids: string[]; signal: AbortSignal; respond: (response: Response) => void }[] = [];
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    const path = new URL(url, location.href).pathname;
    if (path === "/settings/ui-lang") return Response.json({});
    expect(path).toBe("/voices/transfer/reveal");
    expect(init.method).toBe("POST");
    expect(new Headers(init.headers).get("x-speech-window")).toBeTruthy();
    const body = JSON.parse(String(init.body));
    expect(Object.keys(body)).toEqual(["ids"]);
    return new Promise<Response>(respond => requests.push({ ids: body.ids, signal: init.signal!, respond }));
  });
  const { default: TrialComparison } = await import("../src/components/voices/TrialComparison");
  const { default: i18n } = await import("../src/lib/i18n");
  const trials: Trial[] = Array.from({ length: count }, (_, i) => ({
    id: "Secret" + i, sampleFirst: false, revealed: false,
    recipe: { reference_id: "Private", generation: "Hidden", mode: i ? "ref_text" : "timbre",
      engine: "Engine" + i, automatic_stress: false, seed: 987 },
  }));
  const onApply = vi.fn();
  const screen = (items: Trial[]) => <TrialComparison trials={items} primary="" secondary=""
    onApply={onApply} onCancel={vi.fn()} renderPlayer={(_, label) => <audio aria-label={label} />} />;
  vi.spyOn(Math, "random").mockReturnValue(0);
  const view = await mount(screen(trials));
  const { container } = view;
  const radios = () => [...container.querySelectorAll<HTMLInputElement>("input")];
  const choose = (index: number) => act(async () => radios()[index].click());
  const click = (label: string) => act(async () => {
    [...container.querySelectorAll("button")].find(b => b.textContent === label)!.click();
  });
  const answer = (index: number, patch: object = {}) => {
    const { ids, respond } = requests[index];
    const modes = ids.map(id => trials.find(trial => trial.id === id)!.recipe!.mode);
    return act(async () => respond(Response.json({ ids, modes, comparable: true, ...patch })));
  };
  return { ...view, screen, trials, requests, choose, click, answer, radios, onApply, i18n, t: i18n.t.bind(i18n) };
}

it("reveals only chosen pairs in side order and binds reversed scores by ID without ranking", async () => {
  const { container, requests, choose, click, answer, radios, onApply, i18n, t } = await setup(3);
  const players = [...container.querySelectorAll("audio")];
  await choose(1);
  expect(container.innerHTML).not.toMatch(/Secret|Private|Hidden|Engine|987|WeSpeaker|ref_text|timbre/);
  expect(requests).toHaveLength(0);
  await click(t("clipCompare.reveal"));
  expect(requests.map(r => r.ids)).toEqual([["Secret1", "Secret2"], ["Secret2", "Secret0"]]);
  await answer(1, { comparable: false });
  await answer(0, { wespeaker: [{ id: "Secret2", score: 0 }, { id: "Secret1", score: 0.91 }] });
  const details = container.querySelectorAll("section");
  expect(details[1].textContent).toContain(t("trialReveal.different"));
  expect(details[1].textContent).toContain(t("trialReveal.unavailable"));
  expect(details[1].textContent).toContain(t("clipCompare.timbre"));
  expect(details[0].textContent).toContain(t("clipCompare.refText"));
  expect(details[0].textContent).toContain(t("trialReveal.seed", { value: "987" }));
  expect(details[0].textContent).toContain(t("trialReveal.comparable"));
  const lines = [...details[0].querySelectorAll("p")];
  expect(lines.find(p => p.textContent?.includes("Engine1"))?.textContent)
    .toContain(t("trialReveal.score", { value: (0.91).toLocaleString(i18n.language) }));
  expect(lines.find(p => p.textContent?.includes("Engine2"))?.textContent)
    .toContain(t("trialReveal.score", { value: "0" }));
  expect(container.textContent).toContain(t("trialReveal.limits"));
  expect(container.innerHTML).not.toMatch(/Secret|Private|Hidden/);
  expect(radios()[1].checked).toBe(true);
  players.forEach((player, index) => expect(container.querySelectorAll("audio")[index]).toBe(player));
  expect(onApply).not.toHaveBeenCalled();
  await click(t("trialComparison.apply"));
  expect(onApply).toHaveBeenCalledExactlyOnceWith("Secret2");
});

it("keeps a single measurement and marks only the unmeasured side unavailable", async () => {
  const { container, choose, click, answer, t } = await setup(2);
  await choose(0);
  await click(t("clipCompare.reveal"));
  await answer(0, { wespeaker: [{ id: "Secret1", score: 1 }] });
  const lines = [...container.querySelectorAll("section p")];
  const measured = lines.find(line => line.textContent?.includes("Engine1"));
  expect(measured?.textContent).toContain(t("trialReveal.score", { value: "1" }));
  expect(measured?.textContent).not.toContain(t("trialReveal.unavailable"));
  expect(lines.find(line => line.textContent?.includes("Engine0"))?.textContent)
    .toContain(t("trialReveal.unavailable"));
});

it("treats an empty measurement list as unavailable on both sides", async () => {
  const { container, choose, click, answer, t } = await setup(2);
  await choose(1);
  await click(t("clipCompare.reveal"));
  await answer(0, { wespeaker: [] });
  expect([...container.querySelectorAll("section p")].filter(line =>
    line.textContent?.includes(t("trialReveal.unavailable")))).toHaveLength(2);
});

it("rejects incomplete or mismatched data and allows retry without changing the choice", async () => {
  const { container, requests, choose, click, answer, radios, t } = await setup(2);
  await choose(0);
  await click(t("clipCompare.reveal"));
  const invalid = [{ ids: ["Secret0", "Secret1"] }, { modes: ["ref_text"] },
    { modes: ["timbre", "ref_text"] },
    { wespeaker: [{ id: "Other", score: 1 }] },
    { wespeaker: [{ id: "Secret1", score: 1 }, { id: "Secret1", score: 0 }] },
    { wespeaker: [{ id: "Secret1" }] },
    { wespeaker: [{ id: "Secret1", score: "0" }] }];
  for (const [index, patch] of invalid.entries()) {
    await answer(index, patch);
    expect(container.querySelector('[role="alert"]')?.textContent).toBe(t("trialReveal.failed"));
    expect(container.textContent).not.toContain("Engine");
    await click(t("trialReveal.retry"));
  }
  await act(async () => requests[invalid.length].respond(Response.json(
    { error: "transfer_gone", detail: "Private" }, { status: 410 })));
  expect(container.textContent).toContain(t("trialReveal.gone"));
  expect(container.innerHTML).not.toContain("Private");
  await click(t("trialReveal.retry"));
  await answer(invalid.length + 1);
  expect(container.textContent).toContain("Engine1");
  expect(radios()[0].checked).toBe(true);
});

it("discards obsolete replies after changing choice or replacing the group", async () => {
  const { container, requests, choose, click, answer, radios, rerender, screen, trials, t } = await setup(3);
  await choose(0);
  await click(t("clipCompare.reveal"));
  await choose(1);
  expect(requests[1].signal.aborted).toBe(true);
  expect(requests[2].ids).toEqual(["Secret2", "Secret0"]);
  await answer(1);
  expect(container.textContent).not.toContain("Engine");
  await rerender(screen(trials.slice(1)));
  expect(requests.every(request => request.signal.aborted)).toBe(true);
  await answer(2);
  expect(container.innerHTML).not.toMatch(/Engine|987|WeSpeaker/);
  expect(radios().some(radio => radio.checked)).toBe(false);
});
