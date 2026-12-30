import { act, createElement } from "react";
import { expect, it, vi } from "vitest";
import RhythmProposals from "../src/components/performance/RhythmProposals";
import { ActingContext, type ActingScope } from "../src/lib/performance/editor";
import { proposeRhythm, type LineDriver, type Review } from "../src/lib/performance/lineEditor";
import { textDigest, type CaptureDriver } from "../src/lib/performance/transport";
import { mount } from "./support/mounted";

vi.mock("../src/lib/person", () => ({ PERSON_ONLY: {}, byPerson: () => true }));
vi.mock("../src/lib/i18n", () => ({ default: { language: "en" } }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

async function fixture(text = "За окном светло") {
  const source = { pid: "book", bid: "a", revision: 3, lineAllowed: true, lineText: "Мама дома" } as CaptureDriver;
  const reading = { id: "b", rev: 2, digest: await textDigest(text) };
  const target = { ...source, bid: "b", approvedReading: reading, lineText: text };
  const request = vi.fn<LineDriver["request"]>();
  const driver: LineDriver = { key: "source", sampleLang: "ru", sampleRate: 16000,
    current: () => true, capture: source, text: source.lineText!, request };
  const review = { review_id: crypto.randomUUID(), transcript: "private", anchors: [{ after: 4, frame: 4000 }],
    context: { projectId: "book", blockId: "a", languagePlanRev: 3,
      selected: { id: "a", rev: 1, digest: await textDigest(driver.text) } } } as Review;
  const scope = (capture: CaptureDriver): ActingScope => ({ capture, role: null, source: "inherit", actions: [], linkedTakes: [] });
  const scopes = new Map([["a", scope(source)], ["b", scope(target)]]);
  const ui = createElement(ActingContext.Provider, { value: { pid: "book", revision: 3, scopes } },
    createElement(RhythmProposals, { driver, review }));
  const reply = { saved: false, class: "short", block_id: "b", reading, target_after: 2 };
  return { ui, driver, review, target, request, reply };
}

it("requests only a relative proposal, drops a late response and rechecks the new boundary", async () => {
  const { ui, request, reply, review } = await fixture();
  const { container } = await mount(ui);
  const select = async (index: number, value: string) => act(async () => {
    const input = container.querySelectorAll("select")[index];
    input.value = value;
    input.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await select(0, "b");
  await select(1, "2");
  expect(container.textContent).toContain("fk047.unmarked");
  expect(request).not.toHaveBeenCalled();
  expect(container.querySelector("audio")).toBeNull();
  const pending = Promise.withResolvers<unknown>();
  request.mockReturnValueOnce(pending.promise);
  const check = () => act(async () => container.querySelector("button")!.click());
  await check();
  await vi.waitFor(() => expect(request).toHaveBeenCalledWith("rhythm", {
    request_id: expect.any(String), review_id: review.review_id, source_after: 4,
    operation: { kind: "propose", block_id: "b", reading: reply.reading, target_after: 2 },
  }));
  await select(1, "8");
  await act(async () => pending.resolve(reply));
  expect(container.textContent).not.toContain("fk047.short");
  request.mockRejectedValueOnce(Error("source_pause_unverified")).mockRejectedValueOnce(Error("line_mismatch"))
    .mockResolvedValueOnce({ ...reply, target_after: 8, class: "long" });
  for (const message of ["lineReview.pauseFailed", "fk047.none", "fk047.long"]) {
    await check();
    await vi.waitFor(() => expect(container.textContent).toContain(message));
  }
  expect(request.mock.calls.every(([op]) => op === "rhythm")).toBe(true);
  expect(JSON.stringify(request.mock.calls)).not.toContain("private");
});

it("distinguishes a written duration from a relative mark and an unmeasured gap without requesting audio", async () => {
  const { ui, request } = await fixture("За [pause 500ms] окном <[small]> уже светло");
  const { container } = await mount(ui);
  const choose = (index: number, option: number) => act(async () => {
    const input = container.querySelectorAll("select")[index];
    input.selectedIndex = option;
    input.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await choose(0, 1);
  await choose(1, 1);
  expect(container.querySelector("strong")?.textContent).toBe("fk047.duration");
  expect(container.querySelector("code")?.textContent).toBe("[pause 500ms]");
  await choose(1, 2);
  expect(container.querySelector("strong")?.textContent).toBe("fk047.mark");
  expect(container.querySelector("code")?.textContent).toBe("<[small]>");
  await choose(1, 3);
  expect(container.textContent).toContain("fk047.unmarked");
  expect(container.querySelector("code")).toBeNull();
  expect(request).not.toHaveBeenCalled();
});

it("rejects stale text, revisions, missing evidence and mismatched replies", async () => {
  const { driver, review, target, request, reply } = await fixture();
  for (const change of [{ revision: 4 }, { lineText: "За окном темно" }]) {
    await expect(proposeRhythm(driver, review, { ...target, ...change }, 2)).rejects.toThrow("stale_source");
  }
  await expect(proposeRhythm(driver, { ...review, anchors: [] }, target, 2)).rejects.toThrow("source_pause_unverified");
  expect(request).not.toHaveBeenCalled();
  for (const change of [{ saved: true }, { target_after: 8 }, { reading: { ...reply.reading, rev: 3 } }, { class: "exact" }]) {
    request.mockResolvedValueOnce({ ...reply, ...change });
    await expect(proposeRhythm(driver, review, target, 2)).rejects.toThrow("stale_source");
  }
});

it("rejects a previously valid reply if the target reading changes during the request", async () => {
  const { driver, review, target, request, reply } = await fixture();
  const pending = Promise.withResolvers<unknown>();
  request.mockReturnValueOnce(pending.promise);
  const proposal = proposeRhythm(driver, review, target, 2);
  await vi.waitFor(() => expect(request).toHaveBeenCalledOnce());
  target.approvedReading = { ...reply.reading, rev: reply.reading.rev + 1 };
  pending.resolve(reply);
  await expect(proposal).rejects.toThrow("stale_source");
});
