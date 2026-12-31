// @vitest-environment happy-dom
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount, unmountAll } from "./support/mounted";
import ReferenceCheck from "../src/components/listening/ReferenceCheck";
import ListenExport from "../src/components/listening/ListenExport";
import { listenApi, type ListenLine } from "../src/lib/listen";

vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }) }));
vi.mock("../src/lib/listen", () => ({
  listenApi: { check: vi.fn(), aligned: vi.fn(), subtitleRules: vi.fn(), export: vi.fn() },
  TRANSCRIPT_FORMATS: ["srt", "vtt", "ass", "txt", "json"],
}));
vi.mock("../src/lib/voices", () => ({ errorText: String }));
vi.mock("../src/lib/i18n", () => ({ default: { language: "en" } }));
vi.mock("../src/components/FieldDictation", () => ({ default: () => null }));
vi.mock("../src/components/Hint", () => ({ default: () => null, Tip: ({ children }: React.PropsWithChildren) => children }));
vi.mock("../src/components/speech/FileActions", () => ({ default: ({ file }: { file: string }) => <span>{file}</span> }));

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.spyOn(listenApi, "subtitleRules").mockResolvedValue({ rules: [] });
});
afterEach(async () => {
  await unmountAll();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function button(label: string) {
  const found = Array.from(document.querySelectorAll("button")).find(node => node.textContent === label);
  if (!found) throw new Error(label);
  return found;
}

async function click(label: string) {
  await act(async () => button(label).click());
}

async function typeReference(value: string) {
  const area = document.querySelector("textarea")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(area, value);
    area.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

const lines: ListenLine[] = [{
  id: "a", text: "new", start: 1, end: 2, speaker: "A", approx: false, hidden: false, evidence: null, flag: null,
  words: [{ text: "new", start: 1, end: 2, cut: false }],
}];

it("compares without writing, cancels the preview and applies a confirmed alignment once", async () => {
  vi.spyOn(listenApi, "check").mockResolvedValue({ wer: 1, words: 1, ops: [{ op: "substituted", expected: "new", heard: "old" }] });
  vi.spyOn(listenApi, "aligned").mockResolvedValue({ lines });
  const props = { pid: "p", reference: "old", onReference: vi.fn(), onAlign: vi.fn(), onClose: vi.fn() };
  const { container } = await mount(<ReferenceCheck {...props} />);
  await typeReference("new");
  await click("listen.compare");
  expect(container.textContent).toContain("new → old");
  await click("uxreference.preview");
  expect(container.textContent).toContain("1.000 – 2.000");
  await click("common.cancel");
  expect(container.textContent).not.toContain("uxreference.apply");
  await click("uxreference.preview");
  expect(props.onReference).not.toHaveBeenCalled();
  expect(props.onAlign).not.toHaveBeenCalled();
  expect(props.onClose).not.toHaveBeenCalled();
  const apply = button("uxreference.apply");
  await act(async () => { apply.click(); apply.click(); });
  expect(props.onReference).toHaveBeenCalledWith("new");
  expect(props.onAlign).toHaveBeenCalledExactlyOnceWith(lines);
  expect(props.onClose).toHaveBeenCalledTimes(1);
});

it("rejects a late alignment after editing and drops an existing preview on reference replacement", async () => {
  let finish!: (answer: { lines: ListenLine[] }) => void;
  vi.spyOn(listenApi, "aligned").mockImplementationOnce(() => new Promise(resolve => { finish = resolve; })).mockResolvedValue({ lines });
  const props = { pid: "p", reference: "old", onReference: vi.fn(), onAlign: vi.fn(), onClose: vi.fn() };
  const { container, rerender } = await mount(<ReferenceCheck {...props} />);
  await click("uxreference.preview");
  await typeReference("new");
  await act(async () => finish({ lines }));
  expect(container.textContent).not.toContain("uxreference.apply");
  await click("uxreference.preview");
  expect(container.textContent).toContain("uxreference.apply");
  await rerender(<ReferenceCheck {...props} reference="other" />);
  expect(container.textContent).not.toContain("uxreference.apply");
  expect(props.onAlign).not.toHaveBeenCalled();
});

it("discards a late subtitle file, filters warnings and clears the result on option changes", async () => {
  const output = { file: "new.txt", text: "sample", too_fast: 2, digits_unknown: 1 };
  let finish!: (answer: typeof output) => void;
  const make = vi.spyOn(listenApi, "export").mockImplementationOnce(() => new Promise(resolve => { finish = resolve; })).mockResolvedValue(output);
  const { container } = await mount(<ListenExport pid="p" onClose={vi.fn()} />);
  await click("listen.make · SRT");
  await click("txt");
  await act(async () => finish({ ...output, file: "old.srt" }));
  expect(container.querySelector("pre")).toBeNull();
  expect(container.textContent).not.toContain("old.srt");
  expect(container.querySelector("select")).toBeNull();
  expect(container.textContent).toContain("listen.withTimes");
  const digits = container.querySelectorAll("input")[1];
  await act(async () => digits.click());
  await click("listen.make · TXT");
  expect(make).toHaveBeenLastCalledWith("p", "txt", true, true, "", true);
  expect(container.textContent).toContain("new.txt");
  expect(container.textContent).toContain("listen.digitsUnknown");
  expect(container.textContent).not.toContain("listen.tooFast");
  await act(async () => digits.click());
  expect(container.textContent).not.toContain("new.txt");
  await click("json");
  expect(container.querySelector("input")).toBeNull();
  await click("listen.make · JSON");
  expect(container.querySelector('[role="status"]')).toBeNull();
});
