import { act, createRef } from "react";
import DeliveryDialog from "../src/components/speech/DeliveryDialog";
import * as engines from "../src/lib/engines";
import { afterEach, expect, it, onTestFinished, vi } from "vitest";
import DirectorAsk from "../src/components/speech/DirectorAsk";
import FragmentRevoice from "../src/components/speech/FragmentRevoice";
import { speechApi } from "../src/lib/speech";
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

it("dictates into a normalized multiline fragment and submits literal line endings only on Run", async () => {
  const audio = recording();
  const submit = vi.spyOn(speechApi, "fragmentVoice").mockResolvedValue({ job_id: "job" });
  const source = "\u{1f600}\r\nма\u0301ма\r中文\n!";
  const line = block("line", source, [], { active: null });
  const done = vi.fn();
  const { container } = await mount(<FragmentRevoice pid="p" block={line} engine="local"
    follow={async () => ({ adopted: true, passed: true })} onClose={vi.fn()} onDone={done} onWarn={vi.fn()} />);
  const [area, phrase] = container.querySelectorAll("textarea");
  const mic = container.querySelector<HTMLButtonElement>("button[data-person-only]")!;
  expect(mic.disabled).toBe(true);
  await act(async () => {
    area.value = source.replace(/\r\n?/g, "\n");
    area.setSelectionRange(4, 11);
    area.dispatchEvent(new MouseEvent("mouseup", { bubbles: true }));
  });
  expect(phrase.value).toBe("а\u0301ма\n中文");
  phrase.focus();
  phrase.setSelectionRange(0, 4);
  await dictate(mic);
  await audio.deliver();
  expect(phrase.value).toBe("тише\n中文");
  expect(submit).not.toHaveBeenCalled();
  const run = Array.from(container.querySelectorAll("button"))
    .find(button => button.textContent === "speech.fragmentRevoiceRun")!;
  await act(async () => run.click());
  expect(submit).toHaveBeenCalledExactlyOnceWith("p", "line", {
    from: 4, to: 11, expect_text: source, expect_take: null, text: "тише\r中文",
  });
  expect(done).toHaveBeenCalledOnce();
});

it.each(["project", "text", "selection", "close", "speaker", "hidden"])("rejects late director dictation after %s", async change => {
  const audio = recording();
  const direct = vi.fn();
  const render = (changed: boolean) => {
    const pid = changed && change === "project" ? "other" : "p";
    const text = changed && change === "text" ? "replacement" : "original";
    const selected = changed && change === "selection" ? ["b"] : ["a"];
    const blocks = [block("a", text, [], {
      speaker: changed && change === "speaker" ? "Bob" : "Alice",
      hidden: changed && change === "hidden",
    }), block("b", "second")];
    return changed && change === "close" ? <></> :
      <DirectorAsk mode={change === "text" ? "extend" : "rewrite"}
        pid={pid} blocks={blocks} selected={selected}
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

it("does not reread the script when a queue refresh recreates the selection", async () => {
  const readText = vi.fn(() => "same");
  const blocks = [{ ...block("a", "same"), get text() { return readText(); } }];
  const render = () => <DirectorAsk mode="rewrite" pid="p" blocks={blocks} selected={["a"]}
    busy={false} error={null} onRun={vi.fn()} onClose={vi.fn()} />;
  const { rerender } = await mount(render());
  expect(readText).toHaveBeenCalled();
  readText.mockClear();
  await rerender(render());
  expect(readText).not.toHaveBeenCalled();
});

it("keeps dictation across queue rerenders and runs only on explicit submit", async () => {
  const audio = recording();
  const run = vi.fn();
  const render = (queue: number) => <DirectorAsk mode="rewrite"
    pid="p" blocks={[block("a", "same")]} selected={["a"]}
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

it.each([false, true])("keeps delivery dictation local until Apply and rejects conflicts: changed=%s", async changed => {
  const audio = recording();
  vi.spyOn(engines, "useEngines").mockReturnValue([]);
  const dialog = createRef<HTMLDialogElement>();
  const patch = vi.fn();
  const close = vi.fn();
  const initial = { value: "A\nold!", from: 2, to: 5 };
  const render = (text: string) => <DeliveryDialog pid="p" block={block("a", text)}
    engine="local" voice={null} lang="ru" index={0} initial={initial} dialog={dialog}
    patch={patch} close={close} />;
  const { rerender } = await mount(render("A\r\nold!"));
  const area = dialog.current!.querySelector("textarea")!;
  const mic = dialog.current!.querySelector<HTMLButtonElement>("button[data-person-only]")!;
  await dictate(mic);
  if (changed) await rerender(render("external edit"));
  await audio.deliver();
  expect(patch).not.toHaveBeenCalled();
  expect(close).not.toHaveBeenCalled();
  const apply = Array.from(dialog.current!.querySelectorAll<HTMLButtonElement>("footer button"))
    .find(button => button.textContent === "speech.deliveryApply")!;
  if (changed) {
    expect(audio.ops).toEqual(["start", "finish", "cancel"]);
    expect(audio.insert).not.toHaveBeenCalled();
    expect(area.value).toBe(initial.value);
    expect(mic.disabled).toBe(true);
    expect(apply.disabled).toBe(true);
    return;
  }
  expect(area.value).toBe("A\nтише!");
  expect(document.activeElement).toBe(area);
  await act(async () => apply.click());
  expect(patch).toHaveBeenCalledExactlyOnceWith({ text: "A\r\nтише!" });
  expect(close).toHaveBeenCalledOnce();
});

it.each(["startBlock", "endBlock"])("cancels a partial note when the live %s changes", async endpoint => {
  const audio = recording();
  vi.spyOn(marks, "listAnnotations").mockResolvedValue({ annotations: [], invalid_ids: [], revision: 1 });
  const saved = project([block("a", "original")]);
  const render = (text: string) => <DirectorReviewAnnotations pid="p" project={saved}
    textOf={id => id === "a" ? text : id} snapshot="s" revision={1} signals={[]} />;
  const { container, rerender } = await mount(render("original"));
  for (const [label, value] of [["speech.chapter", "c"], ["directorMarksUi." + endpoint, "a"]]) {
    const select = container.querySelector<HTMLSelectElement>('select[aria-label="' + label + '"]')!;
    await act(async () => {
      select.value = value;
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(select.value).toBe(value);
  }
  const note = container.querySelector("textarea")!;
  note.focus();
  await dictate(container.querySelector<HTMLButtonElement>("form button[data-person-only]")!);
  await rerender(render("changed"));
  await audio.deliver();
  expect(audio.ops).toEqual(["start", "finish", "cancel"]);
  expect(audio.insert).not.toHaveBeenCalled();
  expect(note.value).toBe("");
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
