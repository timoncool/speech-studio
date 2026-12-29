import { act } from "react";
import { afterEach, expect, it, onTestFinished, vi } from "vitest";
import DirectorAsk from "../src/components/speech/DirectorAsk";
import { OwnRefField } from "../src/components/speech/BlockRow";
import DirectorReviewAnnotations from "../src/components/speech/DirectorReviewAnnotations";
import * as marks from "../src/lib/directorAnnotations";
import * as person from "../src/lib/person";
import { block, project } from "./support/factories";
import { mount } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key } }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key, i18n: { language: "ru" } }) }));

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const reply = (body: unknown) => new Response(JSON.stringify(body), { headers: { "Content-Type": "application/json" } });

function recording() {
  vi.spyOn(person, "byPerson").mockReturnValue(true);
  const insert = vi.fn((command: string, _show: boolean, text: string) => {
    const field = document.activeElement;
    if (command !== "insertText" || !(field instanceof HTMLTextAreaElement)) return false;
    field.setRangeText(text, field.selectionStart, field.selectionEnd, "end");
    field.dispatchEvent(new Event("input", { bubbles: true }));
    return true;
  });
  for (const [name, value] of Object.entries({ queryCommandSupported: (name: string) => name === "insertText", execCommand: insert })) {
    const previous = Object.getOwnPropertyDescriptor(document, name);
    Object.defineProperty(document, name, { configurable: true, value });
    onTestFinished(() => {
      if (previous) Object.defineProperty(document, name, previous);
      else Reflect.deleteProperty(document, name);
    });
  }
  const ops: string[] = [];
  let finish!: () => void;
  const pending = new Promise<void>(resolve => { finish = resolve; });
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    if (!url.endsWith("/record/dictation")) throw new Error(url);
    const { op } = JSON.parse(String(init.body));
    ops.push(op);
    if (op === "start") return reply({ session: "local" });
    if (op === "finish") {
      await pending;
      return reply({ final: true, text: "тише" });
    }
    if (op === "cancel") return reply({ ok: true });
    throw new Error(op);
  });
  return { ops, insert, deliver: () => act(async () => finish()) };
}

async function dictate(button: HTMLButtonElement) {
  await act(async () => button.click());
  await act(async () => button.click());
}

it.each(["project", "text", "selection", "close"])("rejects late director dictation after %s", async change => {
  const audio = recording();
  const direct = vi.fn();
  const render = (changed: boolean) => {
    const pid = changed && change === "project" ? "other" : "p";
    const text = changed && change === "text" ? "replacement" : "original";
    const selected = changed && change === "selection" ? ["b"] : ["a"];
    return changed && change === "close" ? <></> :
      <DirectorAsk mode={change === "text" ? "extend" : "rewrite"} count={selected.length}
        targetKey={JSON.stringify([pid, [["a", text], ["b", "second"]], selected])}
        busy={false} error={null} onRun={direct} onClose={vi.fn()} />;
  };
  const { container, rerender } = await mount(render(false));
  await dictate(container.querySelector<HTMLButtonElement>("button[data-person-only]")!);
  await rerender(render(true));
  await audio.deliver();
  expect(audio.ops).toEqual(["start", "finish", "cancel"]);
  expect(audio.insert).not.toHaveBeenCalled();
  if (change !== "close") expect(container.querySelector("textarea")!.value).toBe("");
  expect(direct).not.toHaveBeenCalled();
});

it("keeps dictation across queue rerenders and runs only on explicit submit", async () => {
  const audio = recording();
  const run = vi.fn();
  const render = (queue: number) => <DirectorAsk mode="rewrite" count={1} targetKey="same"
    busy={false} error={null} onRun={(text, minutes) => run(queue, text, minutes)} onClose={vi.fn()} />;
  const { container, rerender } = await mount(render(0));
  const area = container.querySelector("textarea")!;
  const mic = container.querySelector<HTMLButtonElement>("button[data-person-only]")!;
  expect(mic).toBeTruthy();
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(area, "A\n\u{1f600}громче!");
    area.dispatchEvent(new Event("input", { bubbles: true }));
  });
  area.setSelectionRange(4, 10);
  await act(async () => mic.click());
  await rerender(render(1));
  await act(async () => mic.click());
  await rerender(render(2));
  await audio.deliver();
  expect(audio.ops).toEqual(["start", "finish"]);
  expect(audio.insert).toHaveBeenCalledTimes(1);
  expect(area.value).toBe("A\n\u{1f600}тише!");
  expect(document.activeElement).toBe(area);
  expect(run).not.toHaveBeenCalled();
  await act(async () => container.querySelector<HTMLButtonElement>("button[type=submit]")!.click());
  expect(run).toHaveBeenCalledWith(2, area.value, 3);
});

it.each(["saved", "live"])("cancels a note when the %s interior block text changes without a new revision", async source => {
  const audio = recording();
  vi.spyOn(marks, "listAnnotations").mockResolvedValue({
    annotations: [{ id: "m", chapter: "c", start_id: "a", end_id: "z", plan: { kind: "note", text: "keep" } }],
    invalid_ids: [], revision: 1,
  });
  const documentWith = (text: string) => project([block("a", "first"), block("b", text), block("z", "last")]);
  const saved = documentWith("original");
  const render = (text: string) => <DirectorReviewAnnotations pid="p"
    textOf={id => source === "live" && id === "b" ? text : id}
    project={source === "live" ? saved : documentWith(text)}
    snapshot="s" revision={1} signals={[]} />;
  const { container, rerender } = await mount(render("original"));
  await act(async () => container.querySelector<HTMLButtonElement>('[data-annotation-id="m"] button')!.click());
  container.querySelector("textarea")!.focus();
  await dictate(container.querySelector<HTMLButtonElement>("form button[data-person-only]")!);
  await rerender(render("changed"));
  await audio.deliver();
  expect(audio.ops).toEqual(["start", "finish", "cancel"]);
  expect(audio.insert).not.toHaveBeenCalled();
  expect(container.querySelector("textarea")!.value).toBe("keep");
});

it.each([true, false])("allows reference edits independently of take protection: locked=%s", async locked => {
  const audio = recording();
  const patch = vi.fn();
  const own_ref = { file: "local.wav", text: "old", whole: true };
  const source = block("a", "line", [], { review: locked ? "" : "approved", own_ref });
  const { container } = await mount(<OwnRefField pid="p" block={source} a={{ locked, patch, ownRef: vi.fn() }} />);
  const area = container.querySelector("textarea")!;
  area.focus();
  area.setSelectionRange(0, 3);
  const mic = container.querySelector<HTMLButtonElement>("button[data-person-only]")!;
  expect(mic.disabled).toBe(false);
  await dictate(mic);
  await audio.deliver();
  expect(patch).toHaveBeenCalledExactlyOnceWith({ own_ref: { ...own_ref, text: "тише" } });
});

it("discards a late finish when focus moves between two listener remarks", async () => {
  const audio = recording();
  vi.spyOn(marks, "listAnnotations").mockResolvedValue({ annotations: [], invalid_ids: [], revision: 1 });
  const signals = ["a", "b"].map(id => ({ id, fingerprint: id, kind: "next" as const, delta_pct: 1, decision: null }));
  const { container } = await mount(<DirectorReviewAnnotations pid="p" project={project([block("a", "one"), block("b", "two")])}
    textOf={id => id} snapshot="s" revision={1} signals={signals} />);
  const fields = container.querySelectorAll("textarea");
  const buttons = container.querySelectorAll<HTMLButtonElement>("button[data-person-only]");
  expect(buttons).toHaveLength(3);
  fields[1].focus();
  await dictate(buttons[1]);
  await act(async () => fields[2].focus());
  await audio.deliver();
  expect(audio.ops).toEqual(["start", "finish", "cancel"]);
  expect(audio.insert).not.toHaveBeenCalled();
  expect(Array.from(fields, field => field.value)).toEqual(["", "", ""]);
  expect(document.activeElement).toBe(fields[2]);
  await dictate(buttons[2]);
  expect(audio.ops).toEqual(["start", "finish", "cancel", "start", "finish"]);
  expect(audio.insert).toHaveBeenCalledTimes(1);
  expect(Array.from(fields, field => field.value)).toEqual(["", "", "тише"]);
});
