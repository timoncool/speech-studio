import { act, useEffect } from "react";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { mount, unmountAll } from "./support/mounted";
import { block, project, settings } from "./support/factories";
import type { SpeechProject } from "../src/lib/speech";

let ProjectSettings: typeof import("../src/components/speech/ProjectSettings").default;
let OwnParams: typeof import("../src/components/speech/OwnParams").default;
let BlockRow: typeof import("../src/components/speech/BlockRow").default;
let useSpeechProject: typeof import("../src/lib/useSpeechProject").useSpeechProject;
let voxParent: typeof import("../src/lib/voxAdapterChoice").voxParent;
let editor: ReturnType<typeof useSpeechProject>;
let saved: SpeechProject;
let revision: number;
let loader: string;
let versions: string[];
let profileRender: boolean;
let sampling: boolean;
let denied: boolean;
let conflict: boolean;
let delayed: Promise<Response> | undefined;
const writes: string[] = [];
const requests: string[] = [];
const headers: string[] = [];
const unexpected: string[] = [];
const engine = { id: "voxcpm2", name: "VoxCPM2", params: [], seed_modes: ["random"], presets: [], languages: [],
  tags: [], glued_tags: [], sentence_tags: [], reads: {}, clone: "none" };
const http = async (input: string, init?: RequestInit) => {
  const path = new URL(input, location.href).pathname;
  const h = new Headers(init?.headers);
  if (path.endsWith("/settings/ui-lang")) return Response.json({});
  if (path.endsWith("/voices")) return Response.json({ voices: [], broken: [] });
  if (path.endsWith("/engines")) return Response.json({ engines: [
    sampling ? { ...engine, params: [{ key: "temperature", min: 0, max: 2, step: 0.1, default: 1, kind: "float" }] } : engine,
    { ...engine, id: "other-vox", name: "Other" },
  ] });
  if (path.includes("/voices/voxcpm/")) {
    requests.push(path.split("/").at(-1)!);
    headers.push(h.get("x-speech-window")!);
    if (denied) return Response.json({ error: "forbidden" }, { status: 403 });
    if (path.endsWith("/status")) return Response.json({ profiles: [{ profile_id: "p", loader, can_render: profileRender, can_scale: true }], devices: [], datasets: [] });
    if (path.endsWith("/adapters")) return delayed ?? Response.json({ active_loader: { id: loader, profile_id: "p" },
      adapters: versions.map(adapter_id => ({ adapter_id, profile_id: adapter_id === "wrong" ? "q" : "p",
        can_compare: true, can_render: adapter_id !== "probe", can_scale: true })) });
  }
  if (path.endsWith("/projects/book")) {
    if (init?.method === "PUT") {
      writes.push(h.get("x-project-rev")!);
      revision++;
      if (conflict) {
        saved.settings.params.voxcpm_adapter = { mode: "use", adapter_id: "b", scale: 1 };
        return Response.json({ error: "project_changed" }, { status: 409 });
      }
      saved = JSON.parse(String(init.body));
    }
    return Response.json(saved, { headers: { "x-project-rev": String(revision) } });
  }
  unexpected.push(path);
  throw new Error(path);
};

beforeAll(async () => {
  vi.stubGlobal("fetch", http);
  await import("../src/lib/i18n");
  ProjectSettings = (await import("../src/components/speech/ProjectSettings")).default;
  OwnParams = (await import("../src/components/speech/OwnParams")).default;
  BlockRow = (await import("../src/components/speech/BlockRow")).default;
  useSpeechProject = (await import("../src/lib/useSpeechProject")).useSpeechProject;
  voxParent = (await import("../src/lib/voxAdapterChoice")).voxParent;
});
beforeEach(async () => {
  vi.stubGlobal("fetch", http);
  (await import("../src/lib/api")).resetProjectRevisions();
  revision = 7;
  saved = project([block("line", "one", [], { speaker: "R", fx: "phone", voice: "reader" })], { settings: settings({ engine: engine.id }) });
  loader = "voxr";
  versions = ["a", "b", "wrong", "probe"];
  profileRender = true;
  conflict = denied = sampling = false;
  delayed = undefined;
  requests.length = headers.length = writes.length = unexpected.length = 0;
});
afterEach(async () => {
  await unmountAll();
  vi.unstubAllGlobals();
  const { WINDOW_ID } = await import("../src/lib/api");
  expect(headers.every(h => !!h && h === WINDOW_ID)).toBe(true);
  expect(unexpected).toEqual([]);
});

function Book() {
  const model = useSpeechProject("book");
  useEffect(() => { editor = model; }, [model]);
  const book = model.project;
  if (!book) return null;
  const { params, engine, one_voice } = book.settings;
  const role = book.cast_params?.R;
  const line = book.chapters[0].blocks[0];
  return <>
    <ProjectSettings pid="book" project={book} onChange={model.edit} onClose={vi.fn()} />
    <OwnParams pid="book" engine={engine} value={role} inherited={params} label="role" oneVoice={one_voice}
      onChange={value => model.edit(p => { p.cast_params = value ? { R: value } : {}; return p; })} />
    <BlockRow pid="book" engine={engine} projectEngine={engine} projectLang="ru" speakerEngine={null} voice={line.voice}
      block={line} index={0} state="pending" rendering={false} playing={false} playingTake={null} simple={false}
      variants={null} inheritedParams={role && !role.inherit_sampling ? role : params} adapterParent={voxParent(params, role)}
      oneVoice={one_voice} tint="" stressing={false} doubts={[]} selected={false} selecting={false} open side={null}
      a={{ patch: change => model.edit(p => { Object.assign(p.chapters[0].blocks[0], change); return p; }),
        setText: vi.fn(), setExpression: vi.fn(), split: vi.fn(), mergeNext: vi.fn(), insertAfter: vi.fn(), move: vi.fn(),
        remove: vi.fn(), synth: vi.fn(), cancel: vi.fn(), play: vi.fn(), ab: vi.fn(), playFrom: vi.fn(), select: vi.fn(),
        stress: vi.fn(), pick: vi.fn(), panel: vi.fn(), focus: vi.fn(), release: vi.fn(), ownRef: vi.fn(),
        compare: vi.fn(), fragment: vi.fn(), menu: vi.fn() }} />
  </>;
}

const picks = () => Array.from(document.querySelectorAll<HTMLSelectElement>("select")).filter(s => s.querySelector('option[value="off"]') && !s.querySelector('option[value="acx"]'));
async function choose(select: HTMLSelectElement, value: string) {
  await act(async () => {
    select.value = value;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
}
const save = () => act(async () => { await editor.flush(); });

it("roundtrip", async () => {
  saved.cast_params = { R: { ...settings().params, temperature: 0.7 } };
  const original = structuredClone(saved);
  const first = await mount(<Book />);
  expect(requests.sort()).toEqual(["adapters", "status"]);
  expect(writes).toEqual([]);
  expect(picks().map(s => s.value)).toEqual(["off", "inherit", "inherit"]);
  await choose(picks()[0], "use:a");
  expect(picks()[2].closest("label")!.parentElement!.nextElementSibling!.textContent).toContain("a");
  await choose(picks()[1], "use:b");
  await choose(picks()[2], "off");
  await save();
  expect(writes).toEqual(["7"]);
  expect(saved.cast_params!.R.temperature).toBe(0.7);
  expect(saved.chapters[0].blocks[0]).toEqual({ ...original.chapters[0].blocks[0], params: expect.objectContaining({ inherit_sampling: true, voxcpm_adapter: { mode: "off" } }) });
  await first.unmount();
  await mount(<Book />);
  expect(picks().map(s => s.value)).toEqual(["use:a", "use:b", "off"]);
  expect(document.querySelector('[type="range"]')).toBeNull();
  const nested = structuredClone(editor.project!.chapters);
  for (const one of [true, false]) {
    await act(async () => editor.edit(p => { p.settings.one_voice = one; return p; }));
    expect(picks()).toHaveLength(one ? 1 : 3);
    expect(editor.project!.chapters).toEqual(nested);
  }
  await choose(picks()[2], "inherit");
  await save();
  expect(saved.chapters[0].blocks[0].params).toBeNull();
  expect(writes).toEqual(["7", "8"]);
});

it("engine", async () => {
  saved.settings.engine = "other-vox";
  await mount(<Book />);
  expect(picks()).toHaveLength(0);
  expect(requests).toEqual([]);
  const select = document.querySelector<HTMLSelectElement>('[role=dialog] select')!;
  await choose(select, engine.id);
  await choose(picks()[0], "use:b");
  await choose(select, "other-vox");
  expect(picks()).toHaveLength(0);
  await choose(select, engine.id);
  expect(picks()[0].value).toBe("use:b");
});

it("sampling", async () => {
  sampling = true;
  saved.settings.params.voxcpm_adapter = { mode: "use", adapter_id: "a" };
  await mount(<Book />);
  const toggle = Array.from(document.querySelectorAll("label")).find(l => l.textContent?.startsWith("role"))!.querySelector("input")!;
  await act(async () => toggle.click());
  expect(editor.project!.cast_params!.R.voxcpm_adapter).toBeUndefined();
  await choose(picks()[1], "use:b");
  await act(async () => toggle.click());
  await save();
  expect(saved.cast_params!.R).toMatchObject({ inherit_sampling: true, voxcpm_adapter: { mode: "use", adapter_id: "b" } });
  expect(picks()[2].value).toBe("inherit");
  expect(picks()[2].closest("label")!.parentElement!.nextElementSibling!.textContent).toMatch(/· b$/);
});

it("missing", async () => {
  saved.settings.params.voxcpm_adapter = { mode: "use", adapter_id: "lost" };
  await mount(<Book />);
  expect(Array.from(picks()[0].options, o => o.value)).toEqual(["off", "use:lost", "use:a", "use:b"]);
  expect(picks()[0].selectedOptions[0].disabled).toBe(true);
  await choose(picks()[0], "off");
  await save();
  expect(saved.settings.params.voxcpm_adapter).toEqual({ mode: "off" });
});

it("profile", async () => {
  profileRender = false;
  await mount(<Book />);
  expect(picks()[0].options).toHaveLength(1);
  expect(document.querySelector('[role=alert]')).not.toBeNull();
});

it("forbidden", async () => {
  denied = true;
  await mount(<Book />);
  expect(picks()[0].options).toHaveLength(1);
  expect(requests).toHaveLength(2);
  expect(writes).toEqual([]);
});

it("scale", async () => {
  loader = "audio.cpp";
  await mount(<Book />);
  await choose(picks()[0], "use:a");
  const range = document.querySelector<HTMLInputElement>('input[type="range"]')!;
  for (const scale of [0, 1, 2]) {
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(range, String(scale));
      range.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await save();
    expect(saved.settings.params.voxcpm_adapter).toEqual({ mode: "use", adapter_id: "a", scale });
  }
});

it("collision", async () => {
  conflict = true;
  await mount(<Book />);
  await choose(picks()[0], "use:a");
  await save();
  expect(editor.conflict).not.toBeNull();
  expect(writes).toEqual(["7"]);
  expect(saved.settings.params.voxcpm_adapter).toEqual({ mode: "use", adapter_id: "b", scale: 1 });
  expect(editor.project!.settings.params.voxcpm_adapter).toEqual({ mode: "use", adapter_id: "a" });
});

it("late", async () => {
  let release!: (response: Response) => void;
  delayed = new Promise(resolve => { release = resolve; });
  const props = { engine: engine.id, value: null, inherited: settings().params, label: "role", onChange: vi.fn() };
  const view = await mount(<OwnParams pid="first" {...props} />);
  delayed = undefined;
  versions = ["b"];
  await view.rerender(<OwnParams pid="second" {...props} />);
  await act(async () => release(Response.json({ active_loader: { id: loader, profile_id: "p" }, adapters: [{ adapter_id: "a", profile_id: "p", can_render: true }] })));
  expect(Array.from(picks()[0].options, o => o.value)).toEqual(["inherit", "off", "use:b"]);
  expect(props.onChange).not.toHaveBeenCalled();
});
