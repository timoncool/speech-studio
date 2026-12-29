// @vitest-environment happy-dom
import { act, createElement, type ComponentType } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { WINDOW_ID } from "../src/lib/api";

vi.mock("../src/lib/i18n", () => ({ default: {}, DUB_LANGS: [] }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }) }));
vi.mock("../src/lib/livePlayback", () => ({ onLiveEvents: () => () => {} }));
vi.mock("../src/lib/engines", () => ({ useEngines: () => [{ id: "first", name: "First", params: [], seed_modes: [] },
  { id: "second", name: "Second", params: [], seed_modes: [] }] }));
vi.mock("../src/components/speech/VoicePicker", () => ({
  default: ({ value }: { value: string }) => createElement("output", null, value),
}));
vi.mock("../src/components/speech/OwnParams", () => ({ default: () => null }));
vi.mock("../src/components/Hint", () => ({ default: () => null }));
vi.mock("../src/lib/mcpBridge", async () => {
  const { useEffect } = await import("react");
  return {
    ROLE_CHANGED: "role", PROJECT_CHANGED: "project", SETTINGS_CHANGED: "settings",
    useChanged: (event: string, listener: EventListener) => useEffect(() => {
      window.addEventListener(event, listener);
      return () => window.removeEventListener(event, listener);
    }, [event, listener]),
  };
});

const { VoiceTab } = await vi.importActual<{ VoiceTab: ComponentType }>("../src/components/talk/TalkControls.tsx");
const timbre = { engine: "first", voice: "Reader", params: { temperature: 0.42, top_k: 18 } };
const link = { projectId: "book", characterId: "actor" };
const scope = { ...link, windowId: WINDOW_ID, roleId: "one", revision: 9 };
const profiles = ["one", "two"].map(id => ({ id, name: id, performance: { ...link, characterId: id === "one" ? "actor" : "other" } }));
const refs = ["file", "recording"].map(id => ({ id, rev: 1, purpose: "style" }));
const selection = { roleId: "one", characterId: "actor", mood: "warm", styleRev: "a@3", samples: refs };
function catalog(index = 0) {
  const role = profiles[index];
  return {
    ...timbre, mannerScope: { ...scope, roleId: role.id, ...role.performance },
    manner: index ? null : selection,
    savedRoleManners: {
      profile: { id: role.performance.characterId, moods: { warm: "a@3", serious: "b@2" }, defaultStyleRev: null },
      styles: [{ id: "a", rev: 3, purpose: "style", name: "Warm" }, { id: "b", rev: 2, purpose: "style", name: "Firm" }],
      samples: [...refs, { id: "revoked", rev: 2, purpose: "style" }, { id: "line", rev: 1, purpose: "line" }]
        .map(ref => ({ ...ref, storage: "project", available: true, consent: ref.id !== "revoked", availability: "available",
          sampleLang: "en", path: "D:/private.wav", transcript: "secret", bytes: [13, 37] })),
    },
  };
}

let node: HTMLElement;
let root: Root;
let role: number;
let voice: object;
let posts: Record<string, unknown>[];
const read = vi.fn<() => Promise<Response>>();
const write = vi.fn<(body: Record<string, unknown>) => Promise<Response>>();
const mic = vi.fn();

beforeEach(() => {
  role = 0;
  voice = catalog();
  posts = [];
  read.mockReset().mockImplementation(async () => Response.json(voice));
  write.mockReset().mockImplementation(async body => {
    voice = { ...voice, ...body };
    return Response.json(voice);
  });
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("navigator", { mediaDevices: { getUserMedia: mic } });
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    const path = new URL(url, location.href).pathname;
    if (path === "/speech/roles") return Response.json({ roles: profiles, playing: profiles[role] });
    if (path === "/speech/role") {
      role = profiles.findIndex(p => p.id === JSON.parse(String(init.body)).id);
      voice = catalog(role);
      return Response.json({ playing: profiles[role] });
    }
    if (path !== "/speech/say/voice") throw Error(path);
    if (init.method !== "POST") return read();
    const body = JSON.parse(String(init.body));
    posts.push(body);
    return write(body);
  });
  node = document.createElement("div");
  document.body.appendChild(node);
  root = createRoot(node);
});

afterEach(async () => {
  await act(async () => root.unmount());
  node.remove();
  vi.unstubAllGlobals();
  expect(mic).not.toHaveBeenCalled();
});

const render = () => act(async () => root.render(createElement(VoiceTab)));
const button = (key: string) => Array.from(node.querySelectorAll("button")).find(b => b.textContent === "liveManner." + key)!;
const boxes = () => node.querySelectorAll<HTMLInputElement>('input[type="checkbox"]');
const change = (name: string, value: string) => act(async () => {
  const field = Array.from(node.querySelectorAll("label")).find(l => l.textContent?.includes(name))!.querySelector("select")!;
  field.value = value;
  field.dispatchEvent(new Event("change", { bubbles: true }));
});

it("keeps the voice controls alone when the server omits manner (old server or M1 off)", async () => {
  voice = timbre;
  await render();
  expect(node.textContent).toContain("Reader");
  expect(node.textContent).not.toContain("liveManner");
  expect(posts).toEqual([]);
});

it("saves exact mixed references and clears explicitly without touching sampling", async () => {
  await render();
  expect(node.textContent).toContain("liveManner.saved: Warm");
  expect(node.textContent).not.toContain("private");
  await change("liveManner.mood", "1");
  expect(boxes()[0].labels?.[0].textContent).toContain("liveManner.source");
  expect(boxes()[2].disabled).toBe(true);
  expect(boxes()[3].disabled).toBe(true);
  act(() => { boxes()[0].click(); boxes()[1].click(); });
  expect(posts).toEqual([]);
  expect(node.textContent).toContain("liveManner.saved: Warm");
  await act(async () => button("save").click());
  expect(posts).toEqual([{ ...timbre, mannerScope: scope, manner: { ...selection, mood: "serious", styleRev: "b@2" } }]);
  expect(node.textContent).toContain("liveManner.saved: Firm");
  await act(async () => button("clear").click());
  expect(posts[1]).toEqual({ ...timbre, mannerScope: scope, manner: null });
  await change("speech.engine", "second");
  expect(posts[2]).toEqual({ engine: "second", voice: null, params: null });
});

it("switches roles without writing voice settings", async () => {
  await render();
  await change("talk.role", "two");
  expect(posts).toEqual([]);
  expect(node.textContent).toContain("Reader");
  expect(node.textContent).toContain("liveManner.saved: manner.none");
  await change("liveManner.mood", "1");
  await act(async () => button("save").click());
  expect(posts[0]).toMatchObject({ ...timbre, manner: { roleId: "two", characterId: "other", mood: "serious" } });
});

it("does not accept a write reply for another project", async () => {
  await render();
  await change("liveManner.mood", "1");
  write.mockImplementationOnce(async body => Response.json({ ...voice, ...body, mannerScope: { ...scope, projectId: "other" } }));
  await act(async () => button("save").click());
  expect(node.textContent).toContain("liveManner.stale_source");
  expect(node.textContent).toContain("liveManner.saved: Warm");
  expect(read).toHaveBeenCalledTimes(1);
});

it("does not apply a late write after a role change", async () => {
  let finish!: (response: Response) => void;
  write.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  await render();
  await act(async () => button("clear").click());
  await change("talk.role", "two");
  await act(async () => finish(Response.json({ ...catalog(), manner: null })));
  expect(read).toHaveBeenCalledTimes(2);
  expect(node.textContent).toContain("liveManner.saved: manner.none");
});

it.each([{ projectId: "different" }, { windowId: "different" }, { roleId: "two" }, { characterId: "other" }])(
  "rejects unrelated scope %j", async wrong => {
    voice = { ...catalog(), mannerScope: { ...scope, ...wrong } };
    await render();
    expect(button("save")).toBeUndefined();
    expect(node.textContent).toContain("liveManner.unavailable");
    expect(posts).toEqual([]);
  });

it("reports absent bindings, stale references and revoked consent", async () => {
  voice = { ...timbre, manner: null, mannerReason: "missing_contract" };
  await render();
  expect(node.textContent).toContain("liveManner.missing_contract");
  const changed = catalog();
  changed.savedRoleManners.samples[0].rev++;
  voice = changed;
  await act(async () => button("refresh").click());
  expect(node.textContent).toContain("liveManner.stale_source");
  voice = { ...catalog(), manner: null, mannerReason: "missing_consent" };
  await act(async () => button("refresh").click());
  expect(node.textContent).toContain("liveManner.missing_consent");
  expect(posts).toEqual([]);
});

it.each(["missing_consent", "stale_source", "unavailable"])("keeps the confirmed choice on %s", async error => {
  write.mockResolvedValueOnce(Response.json({ error }, { status: 409 }));
  await render();
  await change("liveManner.mood", "1");
  await act(async () => button("save").click());
  expect(node.textContent).toContain("liveManner." + error);
  expect(node.textContent).toContain("liveManner.saved: Warm");
  expect(node.textContent).toContain("Reader");
  expect(button("refresh").disabled).toBe(false);
});

it("discards reordered reads and a write completing after close", async () => {
  let finish!: (response: Response) => void;
  read.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  await render();
  role = 1;
  voice = catalog(1);
  await act(async () => { window.dispatchEvent(new Event("role")); });
  await act(async () => finish(Response.json(catalog())));
  expect(node.textContent).toContain("liveManner.saved: manner.none");
  write.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  await change("liveManner.mood", "0");
  await act(async () => button("save").click());
  await act(async () => root.render(null));
  await act(async () => finish(Response.json({ ...voice, ...posts[0] })));
  expect(read).toHaveBeenCalledTimes(2);
  expect(node.textContent).toBe("");
});
