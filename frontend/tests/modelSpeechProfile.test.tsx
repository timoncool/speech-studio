import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import { api, SELECTION_CHANGED, type SetupStatus, type VoiceListing } from "../src/lib/api";
import i18n from "../src/lib/i18n";
import { refreshEngines } from "../src/lib/engines";
import { useSpeechProject } from "../src/lib/useSpeechProject";
import { speechApi, type AbSide, type EngineCaps, type SpeechProject } from "../src/lib/speech";
import ProjectSettings from "../src/components/speech/ProjectSettings";
import OwnParams from "../src/components/speech/OwnParams";
import EngineAB from "../src/components/speech/EngineAB";
import BlockRow, { type BlockActions } from "../src/components/speech/BlockRow";

vi.hoisted(() => vi.stubGlobal("fetch", vi.fn(async () => Response.json({ ok: true }))));

const profile = { route_id: "route", session: {}, request: { seed: 17 } };
const route = {
  model: "audio8", engine: "audio.cpp", mode: "streaming", task: "tts", languages: ["en"],
  route_id: "route", selectable: true, running: true, usable: true, planned_backend: "cpu", backend: "cpu",
  runningReleaseId: "first", packages: [{ route_id: "route", unitId: "audio8", installed: true, selected: true,
    variant: "q8_0", release_id: "first", generation: "g1" }],
  profile_params: { session: { incremental_streaming: { type: "boolean" } },
    request: { seed: { type: "integer", minimum: 0, maximum: 100 }, weights: { type: "boolean" } } },
};
const engine = { id: "audio8", name: "Audio8", presets: [], clone: "ref_text", languages: ["en"],
  params: [{ key: "temperature", kind: "float", default: 1, min: 0, max: 2, step: 0.1 }],
  seed_modes: ["random"], ref_text_required: true, tags: [], sentence_tags: [], glued_tags: [] };
const listing = { voices: [{ name: "Reader", audio: "sample.wav", size: 100, audio_revision: "revision1",
  transcript: "Reference.", card: { kind: "clone", lang: "en" } }], broken: [] };
let book: SpeechProject;
const synth = vi.fn();
const pause = vi.fn();
const played = vi.fn();

beforeEach(async () => {
  book = { kind: "speech", name: "Test", settings: { engine: "audio8", lang: "en", voice: "Reader",
    params: { temperature: 1, seed_mode: "random", seed: 12, model_profile: profile },
    qc: { takes: 1, strictness: "normal" }, normalize_off: [], loudness: "off", pause_same_ms: 0, pause_switch_ms: 0 },
    cast: {}, dictionary: [], chapters: [{ id: "chapter", blocks: [{ id: "line", speaker: "A",
      text: "New phrase.", voice: null, direction: "", takes: [], active: null }] }] } as unknown as SpeechProject;
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  vi.stubGlobal("Audio", class {
    readonly src: string;
    constructor(src: string) { this.src = src; }
    play() { played(this.src); return Promise.resolve(); }
    pause = pause;
  });
  vi.spyOn(api, "setupStatus").mockResolvedValue({ engine_capabilities: { schema: 1, routes: [route] } } as unknown as SetupStatus);
  vi.spyOn(api, "voices").mockImplementation(async () => structuredClone(listing) as unknown as VoiceListing);
  vi.spyOn(speechApi, "engines").mockResolvedValue({ engines: [engine, { ...engine, id: "higgs" }] as unknown as EngineCaps[] });
  refreshEngines();
  vi.stubGlobal("fetch", vi.fn(async (url: string, options?: RequestInit) => {
    if (String(url).endsWith("/journal")) return Response.json({ ok: true });
    if (!String(url).endsWith("/projects/book")) throw new Error(String(url));
    if (options?.method === "PUT") book = JSON.parse(String(options.body));
    return Response.json(book, { headers: { "x-project-rev": "1" } });
  }));
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.clearAllMocks();
  vi.unstubAllGlobals();
});

function Editor() {
  const { project, edit, flushStrict } = useSpeechProject("book");
  if (!project) return null;
  const block = project.chapters[0].blocks[0];
  const update = (change: Partial<typeof block>) => edit(p => {
    Object.assign(p.chapters[0].blocks[0], change);
    return p;
  });
  return <>
    <ProjectSettings project={project} onChange={edit} onClose={() => {}} />
    <section id="role"><OwnParams engine={project.settings.engine} value={project.cast_params?.[block.speaker]}
      inherited={project.settings.params} label="Role" onChange={params => edit(p => {
        p.cast_params ||= {};
        if (params) p.cast_params[block.speaker] = params;
        else delete p.cast_params[block.speaker];
        return p;
      })} /></section>
    <ul><BlockRow pid="book" block={block} engine={project.settings.engine} projectEngine={project.settings.engine}
      projectLang="en" speakerEngine={null} voice={block.voice || project.settings.voice} index={0} state="pending"
      rendering={false} playing={false} playingTake={null} simple={false} variants={null} selected={false} selecting={false}
      open side={null} inheritedParams={project.cast_params?.[block.speaker] ?? project.settings.params} tint="" stressing={false}
      doubts={[]} a={{ patch: update, setText: (text: string) => update({ text }), synth, focus: vi.fn(), release: vi.fn() } as unknown as BlockActions} /></ul>
    <button id="save" onClick={() => void flushStrict()} />
  </>;
}

const find = (selector: string) => document.querySelector<HTMLElement>(selector)!;
const roleInput = () => {
  const input = Array.from(document.querySelectorAll<HTMLInputElement>('input[aria-label]'))
    .find(element => element.getAttribute("aria-label") === i18n.t("speech.speaker"));
  expect(input).toBeTruthy();
  return input!;
};
const click = async (element: HTMLElement) => act(async () => element.click());
async function change(element: HTMLElement, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(element), "value")!.set!.call(element, value);
    element.dispatchEvent(new Event(element instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
  });
}
const seed = (root: string) => find(root + ' input[max="100"]') as HTMLInputElement;

it("persists role and block overrides, resets to inheritance and clears model fields across engines", async () => {
  const first = await mount(<Editor />);
  expect(seed("#role").closest("fieldset")!.disabled).toBe(true);
  await click(find('#role input[type="checkbox"]'));
  await change(seed("#role"), "34");
  expect(seed("li").value).toBe("34");
  await click(seed("li").closest("fieldset")!.parentElement!.parentElement!.querySelector("input[type=checkbox]")!);
  await change(seed("li"), "56");
  await click(find("#save"));
  expect(book.cast_params?.A.model_profile?.request.seed).toBe(34);
  expect(book.chapters[0].blocks[0].params?.model_profile?.request.seed).toBe(56);
  await first.unmount();
  await mount(<Editor />);
  expect(seed("li").value).toBe("56");
  const role = roleInput();
  expect(role.value).toBe("A");
  await change(role, "B");
  expect(roleInput().value).toBe("B");
  expect(seed("li").value).toBe("56");
  expect(seed("#role").value).toBe("17");
  await click(seed("li").closest("fieldset")!.parentElement!.parentElement!.querySelector("input[type=checkbox]")!);
  expect(seed("li").value).toBe("17");
  expect(roleInput().value).toBe("B");
  await change(roleInput(), "A");
  expect(roleInput().value).toBe("A");
  expect(seed("li").value).toBe("34");
  await click(find('#role input[type="checkbox"]'));
  expect(seed("li").value).toBe("17");
  await click(find("#save"));
  expect(book.cast_params?.A).toBeUndefined();
  await click(find('#role input[type="checkbox"]'));
  expect(seed("#role").value).toBe("17");
  const select = find('[role=dialog] select');
  await change(select, "higgs");
  await change(select, "audio8");
  await click(find("#save"));
  expect(book.settings.params.model_profile).toBeUndefined();
  expect(book.cast_params?.A.model_profile).toBeUndefined();
  expect(book.chapters[0].blocks[0].params).toBeNull();
});

it("uses the library picker and new text, refuses a missing transcript and missing sample", async () => {
  await mount(<Editor />);
  const picker = find('li [role="combobox"]');
  await act(async () => picker.focus());
  await click(Array.from(document.querySelectorAll<HTMLElement>('[role="option"]')).find(el => el.textContent?.includes("Reader"))!);
  const area = find("li textarea");
  await act(async () => area.focus());
  await change(area, "Another phrase.");
  await act(async () => area.blur());
  await click(find("#save"));
  expect(book.chapters[0].blocks[0]).toMatchObject({ voice: "Reader", text: "Another phrase." });
  const trial = find(`li button[aria-label="${i18n.t("speech.voiceBlock")}"]`);
  await click(trial);
  expect(synth).toHaveBeenCalledWith(false);
  vi.mocked(api.voices).mockResolvedValueOnce({ voices: [{ ...listing.voices[0], transcript: "" }], broken: [] } as unknown as VoiceListing);
  await click(trial);
  expect(find("li [role=alert]").textContent).toContain(i18n.t("speech.voiceTranscriptRequired"));
  vi.mocked(api.voices).mockResolvedValueOnce({ voices: [], broken: [] });
  await click(trial);
  expect(synth).toHaveBeenCalledTimes(1);
});

function pair(onReload: () => void, onClose = vi.fn()) {
  return <EngineAB pid="book" project={book} block={book.chapters[0].blocks[0]} onClose={onClose} onPick={vi.fn()} onReload={onReload} />;
}
const make = () => click(Array.from(document.querySelectorAll("button")).find(b => b.textContent === i18n.t("ab.make"))!);

it.each(["vote", "invalidate"])("compares distinct session/request values: %s", async outcome => {
  const reload = vi.fn();
  const opener = document.createElement("button");
  document.body.append(opener);
  opener.focus();
  const dialog = await mount(pair(reload));
  await change(find(`select[aria-label="${i18n.t("ab.engineN", { n: "2" })}"]`), "audio8");
  await change(seed("[role=dialog]"), "28");
  await change(find("[role=dialog] fieldset fieldset fieldset select"), "true");
  let sides: AbSide[] = [];
  vi.spyOn(speechApi, "ab").mockImplementation(async (_, __, input) => {
    sides = input.map((s, i) => ({ ...s, take: i + 1 }));
    return { job_id: "job" };
  });
  vi.spyOn(api, "watchJob").mockImplementation(async () => ({
    takes: [1, 2], comparison_token: "engine-test", sides: sides.map(side => ({ ...side, voice: "Reader", check: null })),
  }));
  reload.mockImplementation(async () => {
    book.chapters[0].blocks[0].takes = sides.map((side, index) => ({
      n: side.take, file: "line-" + side.take + ".flac", source: "ab", voice: "Reader",
      comparison: { side, pair: "test", index },
    })) as typeof book.chapters[0]["blocks"][0]["takes"];
  });
  await make();
  expect(reload).toHaveBeenCalled();
  expect(document.querySelector("[role=alert]")?.textContent).toBeUndefined();
  expect(sides[0].model_profile).toMatchObject({ session: { incremental_streaming: true }, request: { seed: 28 } });
  expect(sides[1].model_profile).toEqual(profile);
  const variants = Array.from(document.querySelectorAll<HTMLButtonElement>("button[aria-label]")).filter(b => b.textContent);
  await click(variants[0]);
  await click(variants[1]);
  expect(pause).toHaveBeenCalled();
  expect(new Set(played.mock.calls.map(([url]) => url.split("/").pop()))).toEqual(new Set(["line-1.flac", "line-2.flac"]));
  if (outcome === "vote") {
    const number = played.mock.calls[1][0].includes("line-1.flac") ? 1 : 2;
    vi.mocked(globalThis.fetch).mockImplementationOnce(async (url, options) => {
      expect(String(url)).toContain("/director/compare/decision");
      expect(JSON.parse(String(options?.body))).toEqual({ comparison_token: "engine-test", choice: number === 1 ? "a" : "b" });
      book.chapters[0].blocks[0].active = number;
      book.chapters[0].blocks[0].params = { ...book.settings.params, model_profile: sides[number - 1].model_profile };
      return Response.json({ changed: true, active: number });
    });
    await click(Array.from(document.querySelectorAll("button")).find(b => b.textContent === i18n.t("ab.better", { n: "2" }))!);
    expect(reload).toHaveBeenCalledTimes(2);
    expect(document.querySelector("[role=alert]")).toBeNull();
    const restored = await speechApi.get("book");
    expect(restored.chapters[0].blocks[0].active).toBe(number);
    expect(restored.chapters[0].blocks[0].params?.model_profile).toEqual(sides[number - 1].model_profile);
  } else {
    await act(async () => { window.dispatchEvent(new Event(SELECTION_CHANGED)); });
    expect(find('[role=alert]').textContent).toContain(i18n.t("enginePairUi.sourceChanged"));
  }
  expect(pause).toHaveBeenCalledTimes(2);
  await dialog.unmount();
  expect(document.activeElement).toBe(opener);
  opener.remove();
});

it("ignores an old job after a generation change", async () => {
  const reload = vi.fn();
  await mount(pair(reload));
  await change(find(`select[aria-label="${i18n.t("ab.engineN", { n: "2" })}"]`), "audio8");
  await change(seed("[role=dialog]"), "28");
  let finish!: (result: unknown) => void;
  vi.spyOn(speechApi, "ab").mockResolvedValue({ job_id: "pending" });
  vi.spyOn(api, "watchJob").mockImplementation(() => new Promise(resolve => { finish = resolve; }));
  await make();
  await act(async () => {
    window.dispatchEvent(new Event(SELECTION_CHANGED));
    finish(null);
  });
  expect(reload).not.toHaveBeenCalled();
  expect(find('[role=alert]').textContent).toContain(i18n.t("enginePairUi.sourceChanged"));
});
