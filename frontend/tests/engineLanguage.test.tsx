import { act } from "react";
import { expect, it, vi } from "vitest";
import BlockRow, { type BlockActions } from "../src/components/speech/BlockRow";
import ProjectSettings from "../src/components/speech/ProjectSettings";
import { engineLanguages } from "../src/components/speech/langs";
import { block, project, settings } from "./support/factories";
import { mount } from "./support/mounted";

const air = "ru en zh ja ko de fr es it pt pl nl ar fi hi id ms no sv th tr vi yue".split(" ");
const common = { presets: [], params: [], reads: { stress: true } };
const engines = [
  { ...common, id: "audio8", name: "Air", languages: air },
  { ...common, id: "future", name: "Future", languages: ["da", "is", "da", "", "auto"] },
];
vi.mock("../src/lib/engines", () => ({ useEngines: () => engines, CLOUD_ENGINES: [] }));
vi.mock("../src/lib/i18n", () => ({ default: { language: "en", t: (key: string) => key }, DUB_LANGS: [] }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }) }));
vi.mock("../src/lib/voices", () => ({ useVoices: () => ({ listing: null }) }));
vi.mock("../src/components/speech/ModelSpeechProfile", () => ({ default: () => null }));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));
vi.mock("../src/components/speech/EngineSelect", () => ({ default: () => null }));
vi.mock("../src/components/voices/VoiceLibrary", () => ({ default: () => null }));
vi.mock("../src/components/Hint", () => ({ default: () => null, Tip: ({ children }: React.PropsWithChildren) => children }));

function values(select: HTMLSelectElement) {
  return Array.from(select.options, option => option.value);
}

async function choose(select: HTMLSelectElement, value: string) {
  await act(async () => {
    select.value = value;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

it("keeps saved values without asserting support when the manifest is missing or empty", () => {
  for (const caps of [null, { languages: [] }, { languages: [" ", "auto"] }]) {
    const result = engineLanguages(caps, "yue");
    expect(result).toMatchObject({ extra: "yue", known: false, unsupported: false });
    expect(result.choices).toContain("auto");
    expect(result.choices).not.toContain("yue");
  }
});

it("edits the book, filters language voices and retains a saved language across engine changes", async () => {
  const book = project([]);
  Object.assign(book.settings, { engine: "audio8", lang: "auto", lang_voices: { nl: "reader" } });
  const view = () => <ProjectSettings project={book} onChange={edit => edit(book)} onClose={vi.fn()} />;
  const { container, rerender } = await mount(view());
  const lang = container.querySelector<HTMLSelectElement>('[aria-label="speech.lang"]')!;
  expect(values(lang)).toEqual(["auto", ...air]);
  for (const code of ["ar", "yue"]) {
    await choose(lang, code);
    await rerender(view());
    expect(book.settings.lang).toBe(code);
    expect(lang.value).toBe(code);
  }
  const add = container.querySelector<HTMLSelectElement>('[aria-label="speech.langVoiceAdd"]')!;
  expect(values(add)).toEqual(["", ...air.filter(code => code !== "nl" && code !== "yue")]);
  const engine = container.querySelector("select")!;
  await choose(engine, "future");
  await rerender(view());
  expect(book.settings.lang).toBe("yue");
  expect(lang.value).toBe("yue");
  expect(lang.selectedOptions[0].disabled).toBe(true);
  expect(container.textContent).toContain("engineLanguage.unsupported");
  expect(values(add)).toEqual(["", "da", "is"]);
  await choose(lang, "is");
  await rerender(view());
  expect(values(lang)).toEqual(["auto", "da", "is"]);
  expect(book.settings.lang).toBe("is");
  expect(book.settings.lang_voices).toEqual({ nl: "reader" });
});

it("uses the effective speaker or line engine and warns for incompatible overrides and inheritance", async () => {
  const line = block("a", "one", [], { lang: "" });
  const a: BlockActions = {
    patch: change => Object.assign(line, change), setText: vi.fn(), setExpression: vi.fn(), split: vi.fn(),
    mergeNext: vi.fn(), insertAfter: vi.fn(), move: vi.fn(), remove: vi.fn(), synth: vi.fn(), cancel: vi.fn(),
    play: vi.fn(), ab: vi.fn(), playFrom: vi.fn(), select: vi.fn(), stress: vi.fn(), pick: vi.fn(),
    panel: vi.fn(), focus: vi.fn(), release: vi.fn(), ownRef: vi.fn<BlockActions["ownRef"]>(),
    compare: vi.fn(), fragment: vi.fn(), menu: vi.fn(),
  };
  const view = () => <BlockRow pid="p" block={line} a={a} index={0} simple open side={null}
    engine={line.engine || "audio8"} speakerEngine="audio8" projectEngine="future" projectLang="da"
    voice={null} selected={false} selecting={false} stressing={false} doubts={[]} state="pending"
    rendering={false} playing={false} playingTake={null} inheritedParams={settings().params} variants={null} tint="blue" />;
  const { container, rerender } = await mount(view());
  const lang = container.querySelector<HTMLSelectElement>('[aria-label="speech.blockLang"]')!;
  expect(values(lang)).toEqual(["", "auto", ...air]);
  expect(lang.value).toBe("");
  expect(container.textContent).toContain("engineLanguage.unsupported");
  for (const code of ["auto", "nl", "hi"]) {
    await choose(lang, code);
    await rerender(view());
    expect(line.lang).toBe(code);
    expect(lang.value).toBe(code);
    expect(container.textContent).not.toContain("engineLanguage.unsupported");
  }
  line.engine = "future";
  await rerender(view());
  expect(line.lang).toBe("hi");
  expect(lang.value).toBe("hi");
  expect(lang.selectedOptions[0].disabled).toBe(true);
  expect(container.textContent).toContain("engineLanguage.unsupported");
  await choose(lang, "");
  await rerender(view());
  expect(line.lang).toBe("");
  expect(values(lang)).toEqual(["", "auto", "da", "is"]);
  expect(container.textContent).not.toContain("engineLanguage.unsupported");
});
