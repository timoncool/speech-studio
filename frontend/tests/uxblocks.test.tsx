import { act, type ComponentProps } from "react";
import { expect, it, vi } from "vitest";
import BlockRow, { type BlockActions } from "../src/components/speech/BlockRow";
import { DictationTarget } from "../src/lib/blockDictation";
import { insertBlock } from "../src/lib/blockEdits";
import { block, project, settings, take } from "./support/factories";
import { mount } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({ default: { language: "en", t: (key: string) => key } }));
vi.mock("react-i18next", async () => {
  const { ru } = await import("../src/locales/additions/r34row.json");
  return { useTranslation: () => ({ i18n: { language: "ru" }, t: (key: string, options?: { n: number }) =>
    key.startsWith("r34row.") ? ru.r34row[key.slice(7) as keyof typeof ru.r34row].replace("{{n}}", String(options?.n)) : key }) };
});
vi.mock("../src/lib/engines", () => ({ useEngines: () => [] }));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: ({ label }: { label: string }) => <button>{label}</button> }));
vi.mock("../src/components/speech/EngineSelect", () => ({ default: () => null }));
vi.mock("../src/components/speech/OwnParams", () => ({ default: () => null }));
vi.mock("../src/components/performance/SampleCapture", () => ({ default: () => null }));
vi.mock("../src/components/speech/PrepareView", () => ({ default: ({ text }: { text: string }) => <output>{text}</output> }));

function actions(): BlockActions {
  return {
    setText: vi.fn(), setExpression: vi.fn(), patch: vi.fn(), split: vi.fn(), mergeNext: vi.fn(),
    insertAfter: vi.fn(), move: vi.fn(), remove: vi.fn(), synth: vi.fn(), cancel: vi.fn(),
    play: vi.fn(), ab: vi.fn(), playFrom: vi.fn(), select: vi.fn(), stress: vi.fn(), pick: vi.fn(),
    panel: vi.fn(), focus: vi.fn(), release: vi.fn(), ownRef: vi.fn<BlockActions["ownRef"]>(),
    compare: vi.fn(), fragment: vi.fn(), restart: vi.fn(), menu: vi.fn(),
  };
}

function row(a: BlockActions, props: Partial<ComponentProps<typeof BlockRow>>) {
  return <BlockRow key={props.block?.id} pid="p" block={block("a", "one")} index={0} a={a} simple={false} open={false}
    side={null} engine="higgs" projectEngine="higgs" projectLang="ru" speakerEngine={null} voice={null}
    selected={false} selecting={false} stressing={false} doubts={[]} state="pending" rendering={false}
    playing={false} playingTake={null} inheritedParams={settings().params} variants={null} tint="blue"
    {...props} />;
}

it("keeps a long role editable and inserts after the focused line, not the selected one", async () => {
  const name = "Рассказчица из северного города ".repeat(5);
  const multiline = "two\nsecond line\nthird line";
  const book = project([block("a", "one"), block("b", multiline, [], { speaker: name }), block("c", "three")]);
  const lines = book.chapters[0].blocks;
  const neighbours = structuredClone([lines[0], lines[2]]);
  const a = actions();
  const { container } = await mount(<ol>{lines.map((line, index) =>
    row({ ...a, patch: change => { a.patch(change); Object.assign(line, change); },
      insertAfter: () => insertBlock(book, line.id, "below", "new") },
      { block: line, index, selected: index === 0, selecting: true, speakers: [name] })
  )}</ol>);
  const target = container.querySelector("#block-b")!;
  const speaker = target.querySelector<HTMLInputElement>('input[aria-label="speech.speaker"]')!;
  expect(speaker.value).toBe(name);
  expect(speaker.title).toBe(name);
  expect(speaker.labels![0].querySelector(".sr-only")!.textContent).toBe("speech.speaker");
  expect(target.querySelector("select")!.options).toHaveLength(1);
  await act(async () => {
    speaker.focus();
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(speaker, name + "II");
    speaker.dispatchEvent(new Event("input", { bubbles: true }));
  });
  expect(a.patch).toHaveBeenCalledExactlyOnceWith({ speaker: name + "II" });
  expect(lines[1].speaker).toBe(name + "II");
  expect([lines[0], lines[2]]).toEqual(neighbours);
  expect(target.querySelector("textarea")!.value).toBe(multiline);
  expect(target.textContent).toContain("speech.state_pending");
  const plus = target.querySelector<HTMLButtonElement>('button[aria-label="speech.insertAfter"]')!;
  expect(plus.querySelector(".sr-only")!.textContent).toBe("speech.insertAfter");
  await act(async () => plus.focus());
  expect(document.activeElement).toBe(plus);
  await act(async () => plus.click());
  expect(lines.map(line => line.id)).toEqual(["a", "b", "new", "c"]);
  expect(a.play).not.toHaveBeenCalled();
  expect(a.synth).not.toHaveBeenCalled();
  expect(a.select).not.toHaveBeenCalled();
});

it("keeps playback and synthesis direct and groups secondary actions without mounting take settings", async () => {
  const a = actions();
  a.takeAccess = vi.fn();
  const { container, rerender } = await mount(row(a, {}));
  const button = (label: string) => container.querySelector<HTMLButtonElement>('button[aria-label="' + label + '"]')!;
  expect(button("speech.play").disabled).toBe(true);
  await act(async () => button("speech.voiceBlock").click());
  expect(a.synth).toHaveBeenCalledExactlyOnceWith(false);
  const ready = { block: block("a", "one", [take(1)]), state: "ready" as const };
  await rerender(row(a, ready));
  expect(a.takeAccess).not.toHaveBeenCalled();
  expect(container.querySelector('[aria-label="speech.takes"]')).toBeNull();
  expect(button("speech.play").closest("details")).toBeNull();
  expect(button("speech.newTake").closest("details")).toBeNull();
  await act(async () => {
    button("speech.play").click();
    button("speech.newTake").click();
  });
  expect(a.play).toHaveBeenCalledOnce();
  expect(a.synth).toHaveBeenLastCalledWith(true);
  const group = button("speech.fragmentRevoice").closest("details")!;
  expect(group.open).toBe(false);
  await act(async () => group.querySelector("summary")!.click());
  expect(group.open).toBe(true);
  await act(async () => {
    button("speech.fragmentRevoice").click();
    button("pr036edit.restart").click();
  });
  expect(a.fragment).toHaveBeenCalledOnce();
  expect(a.restart).toHaveBeenCalledOnce();
  const summary = group.querySelector("summary")!;
  expect(summary.getAttribute("aria-label")).toBe("speech.blockMenu");
  await act(async () => {
    const fragment = button("speech.fragmentRevoice");
    fragment.focus();
    fragment.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
  });
  expect(group.open).toBe(false);
  expect(document.activeElement).toBe(summary);
  expect(a.fragment).toHaveBeenCalledOnce();
  expect(a.select).not.toHaveBeenCalled();
  await rerender(row({ ...a, locked: true }, { ...ready, rendering: true }));
  expect(button("speech.fragmentRevoice").disabled).toBe(true);
  await act(async () => button("speech.stopVoice").click());
  expect(a.cancel).toHaveBeenCalledOnce();
});

it("opens one reading preview before voice settings and only keeps an uploaded sample as a take on request", async () => {
  const a = actions();
  const line = block("b", "second", [], { speaker: "Анна" });
  const render = (open: boolean) => row(a, { block: line, index: 1, open });
  const { container, rerender } = await mount(render(false));
  const toggle = container.querySelector<HTMLButtonElement>('[aria-label="speech.blockPanel"]')!;
  await act(async () => { toggle.focus(); toggle.click(); });
  expect(a.panel).toHaveBeenCalledExactlyOnceWith(true);
  await rerender(render(true));
  expect(document.activeElement).toBe(toggle);
  expect(container.querySelector("h3")!.textContent).toBe("Реплика №2 · Анна");
  const summary = Array.from(container.querySelectorAll("summary")).find(item => item.textContent?.includes("speech.howRead"))!;
  expect(container.textContent!.indexOf("speech.howRead")).toBeLessThan(container.textContent!.indexOf("speech.blockVoice"));
  expect(container.querySelector("output")).toBeNull();
  await act(async () => { summary.focus(); summary.click(); });
  await vi.waitFor(() => expect(container.querySelector("output")?.textContent).toBe("second"));
  expect(container.querySelectorAll("output")).toHaveLength(1);
  const sample = Array.from(container.querySelectorAll("fieldset")).find(item => item.querySelector("legend")?.textContent?.includes("Образец голоса"))!;
  const keep = sample.querySelector<HTMLInputElement>('input[aria-describedby]')!;
  expect(keep.labels![0].textContent).toContain("speech.ownRefKeep");
  const description = document.getElementById(keep.getAttribute("aria-describedby")!)!;
  expect(keep.checked).toBe(false);
  expect(description.textContent).toContain("не становится дублем");
  const file = new File(["sample"], "sample.wav");
  const input = sample.querySelector<HTMLInputElement>('input[type="file"]')!;
  Object.defineProperty(input, "files", { value: [file] });
  const upload = () => { input.dispatchEvent(new Event("change", { bubbles: true })); };
  await act(async () => upload());
  expect(a.ownRef).toHaveBeenCalledExactlyOnceWith(file, false, false);
  await act(async () => keep.click());
  expect(description.textContent).toContain("также станет дублем");
  expect(a.ownRef).toHaveBeenCalledOnce();
  await act(async () => upload());
  expect(a.ownRef).toHaveBeenNthCalledWith(2, file, false, true);
  expect(a.patch).not.toHaveBeenCalled();
  expect(a.play).not.toHaveBeenCalled();
  expect(a.synth).not.toHaveBeenCalled();
  expect(a.select).not.toHaveBeenCalled();
});

it("preserves text selection for dictation and Shift+F10 across selection updates and locks approved text", async () => {
  const a = actions();
  const dictate = vi.fn();
  const render = (selected: boolean, approved = false) => <DictationTarget.Provider value={dictate}>
    {row(a, { selected, block: block("a", "one", [], { review: approved ? "approved" : "" }) })}
  </DictationTarget.Provider>;
  const { container, rerender } = await mount(render(false));
  const area = container.querySelector("textarea")!;
  await act(async () => { area.focus(); area.setSelectionRange(1, 3); });
  await rerender(render(true));
  expect(document.activeElement).toBe(area);
  const mic = container.querySelector<HTMLButtonElement>('[aria-label="idea15.title"]')!;
  await act(async () => mic.click());
  expect(dictate).toHaveBeenCalledWith(expect.objectContaining({ area, selected: "ne" }));
  const line = container.querySelector("li")!;
  await act(async () => {
    line.focus();
    line.dispatchEvent(new KeyboardEvent("keydown", { key: "F10", shiftKey: true, bubbles: true, cancelable: true }));
  });
  expect(a.menu).toHaveBeenCalledWith(expect.any(Number), expect.any(Number),
    expect.objectContaining({ area, range: expect.objectContaining({ from: 1, to: 3 }) }));
  await rerender(render(true, true));
  expect(area.readOnly).toBe(true);
  expect(mic.disabled).toBe(true);
});
