// @vitest-environment happy-dom
import { act } from "react";
import { afterAll, beforeAll, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";

let Panel: typeof import("../src/components/speech/DirectorReviewPanel").default;
let i18n: typeof import("../src/lib/i18n").default;
let initial: string;
const request = vi.fn<typeof fetch>();
beforeAll(async () => {
  vi.stubGlobal("fetch", request.mockResolvedValue(Response.json({})));
  i18n = (await import("../src/lib/i18n")).default;
  initial = i18n.language;
  await i18n.changeLanguage("ru");
  Panel = (await import("../src/components/speech/DirectorReviewPanel")).default;
});
afterAll(async () => {
  request.mockResolvedValue(Response.json({}));
  await i18n.changeLanguage(initial);
  vi.unstubAllGlobals();
});

const chapter = { id: "one", title: "Начало", blocks: [
  { id: "a", text: "На рассвете" }, { id: "b", text: "Начался дождь" },
] };
const empty = {
  snapshot: "s", revision: 1, blocks: [], joins: [], signals: [],
  coverage: { measured: 0, selected: 0, sample_rate: 24000 },
};
const absent = { wpm: null, delta_pct: null };
const blocks = chapter.blocks.map(({ id }) => ({
  id, status: "ready", start: null, end: null, wpm: null, active_wpm: null, reason: "no_audio",
  comparisons: { previous: absent, next: absent, approved: absent },
}));

async function open(report: unknown, chapters = [chapter]) {
  request.mockReset().mockImplementation(async input => {
    if (String(input).endsWith("/annotations")) return Response.json({
      revision: 1, invalid_ids: [], annotations: [{
        id: "mark", chapter: "one", start_id: "a", end_id: "b", plan: { kind: "note", text: "Тише" },
      }],
    });
    if (String(input).endsWith("/review")) return Response.json(report);
    throw Error(String(input));
  });
  const jump = vi.fn();
  const { container } = await mount(<Panel pid="p" refresh={{ kind: "speech", chapters }}
    textOf={id => chapter.blocks.find(block => block.id === id)!.text}
    onJump={jump} onClose={vi.fn()} markers={null} pps={1} />);
  const click = async (name: string) => {
    const button = Array.from(container.querySelectorAll("button")).find(item => item.textContent === name);
    if (!button) throw Error(name);
    await act(async () => button.click());
  };
  return { container, jump, click };
}

it("keeps saved marks visible and preserves the collapsed draft through an empty review", async () => {
  const { container, click } = await open(empty);
  const form = container.querySelector("form")!;
  expect(form.hidden).toBe(true);
  expect(container.querySelector("[data-annotation-id]")?.textContent).toContain("Тише");
  expect(container.textContent).not.toContain(i18n.t("directorReviewUi.wholeBook"));
  expect(request).toHaveBeenCalledTimes(1);
  await click("Добавить пометку");
  expect(form.hidden).toBe(false);
  const note = form.querySelector("textarea")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(note, "Черновик");
    note.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await click(i18n.t("uxdirector.collapse"));
  expect(form.hidden).toBe(true);
  await click(i18n.t("directorReviewUi.run"));
  expect(container.textContent).toContain(i18n.t("uxdirector.unmeasured"));
  await click("Добавить пометку");
  expect(container.querySelector("form textarea")).toHaveProperty("value", "Черновик");
  await click(i18n.t("uxdirector.collapse"));
  await click(i18n.t("directorMarksUi.editMark"));
  expect(form.hidden).toBe(false);
  expect(note.value).toBe("Тише");
  expect(request).toHaveBeenCalledTimes(2);
});

it("shows both silent fragments without inventing tempo or claiming a clean check", async () => {
  const { container, click } = await open({ ...empty, blocks, coverage: { ...empty.coverage, selected: 2 } });
  await click(i18n.t("directorReviewUi.run"));
  const details = container.querySelector("details")!;
  expect(details.open).toBe(true);
  for (const block of chapter.blocks) expect(details.textContent).toContain(block.text);
  expect(details.textContent?.split(i18n.t("directorReviewUi.noAudio"))).toHaveLength(3);
  expect(container.textContent).not.toContain(i18n.t("uxdirector.clear"));
  expect(container.querySelector("ul")).toBeNull();
});

it("keeps book and chapter scopes and shows only measured deviations with their actual reference", async () => {
  const report = {
    ...empty, coverage: { ...empty.coverage, measured: 2, selected: 2 },
    blocks: blocks.map((block, index) => ({
      ...block, start: index * 24000, end: (index + 1) * 24000, reason: null,
      wpm: 90, active_wpm: index ? 100 : 125,
      comparisons: { ...block.comparisons, next: index ? absent : { wpm: 100, delta_pct: 25 } },
    })),
    signals: [{ id: "a", kind: "next", delta_pct: 25 }],
  };
  const { container, jump, click } = await open(report, [chapter, { id: "two", title: "Конец", blocks: [] }]);
  const scope = container.querySelector("select")!;
  expect(scope.options[0].textContent).toBe(i18n.t("directorReviewUi.wholeBook"));
  const hint = container.querySelector("input[type=number]")!.getAttribute("aria-describedby")!;
  expect(document.getElementById(hint)?.textContent).toContain("соседними");
  await click(i18n.t("directorReviewUi.run"));
  const row = container.querySelector("ul li")!;
  expect(row.textContent).toContain("На рассвете");
  expect(row.textContent).toContain("125");
  expect(row.textContent).toContain("База: 100");
  expect(row.textContent).toContain("+25");
  expect(container.querySelectorAll("ul li")).toHaveLength(1);
  await act(async () => row.querySelector("button")!.click());
  expect(jump).toHaveBeenCalledWith("a");
  request.mockResolvedValueOnce(Response.json({ ...report, signals: [] }));
  await click(i18n.t("directorReviewUi.recalculate"));
  expect(container.textContent).toContain(i18n.t("uxdirector.clear"));
  expect(container.querySelector("ul")).toBeNull();
  await act(async () => {
    scope.value = "chapter";
    scope.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(scope.nextElementSibling?.textContent).toContain("Конец");
});
