import { readFileSync } from "node:fs";
import { join } from "node:path";
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it, vi } from "vitest";
import { listSources } from "./scanHardcoded";
import { AGENT_ACTION, BUILT_IN_COMMANDS, startBridge } from "../src/lib/mcpBridge";
import { usePublishEditor, type OpenEditor } from "../src/lib/editorBridge";
import BridgeHost from "../src/components/BridgeHost";

vi.mock("../src/lib/api", () => ({ api: {}, BASE: "http://localhost:1234", WINDOW_ID: "test" }));
vi.mock("../src/lib/speech", () => ({ speechApi: {} }));
vi.mock("../src/lib/openProject", () => ({ requestOpen: vi.fn() }));
vi.mock("../src/lib/sfx", () => ({ playSfx: vi.fn() }));
vi.mock("../src/store", () => ({ MODES: ["speech", "listening"], useStore: Object.assign(
  (select: (state: { mode: string; stage: string }) => unknown) => select({ mode: "speech", stage: "ready" }),
  { getState: () => ({ mode: "speech", stage: "ready" }) },
) }));
vi.mock("react-i18next", async original => ({
  ...await original<typeof import("react-i18next")>(),
  useTranslation: () => ({ t: (key: string) => key }),
}));

const SERVER = join(import.meta.dirname, "..", "..", "crates", "speech-server", "src");
const WINDOW_TOOLS = readFileSync(join(SERVER, "app", "tools", "window.rs"), "utf8");
const TOOLS = readFileSync(join(SERVER, "app", "tools", "catalog.rs"), "utf8");

/** Each tool of the window: its name and the command it asks the page for. */
const windowTools = [...WINDOW_TOOLS.matchAll(/name: "((?:ui|editor|player)_\w+)",[\s\S]*?call: \|args\| window\("(\w+)"/g)].map((m) => ({ name: m[1], command: m[2] }));

/** The commands the page registers with useBridgeCommand. */
const pageCommands = new Set(listSources().flatMap((file) => [...readFileSync(file, "utf8").matchAll(/useBridgeCommand\("(\w+)"/g)].map((m) => m[1])));

/** The top-level property names of a tool's JSON schema, as written in its Rust source. */
function schemaFields(source: string, tool: string): string[] {
  const start = source.indexOf(`name: "${tool}",`);
  if (start < 0) throw new Error(`no tool ${tool}`);
  const block = source.slice(start, source.indexOf("call:", start));
  const twin = /like\("(\w+)"/.exec(block);
  if (twin) return schemaFields(TOOLS, twin[1]).filter((field) => field !== "pid" && field !== "response_format");
  if (/schema: nothing/.test(block)) return [];
  if (/schema: project_only/.test(block)) return ["pid"];
  const single = /schema: \|\| id_only\("(\w+)"/.exec(block);
  if (single) return [single[1]];
  const open = block.indexOf("json!({");
  if (open < 0) throw new Error(`${tool}: its schema is not written out`);
  const fields: string[] = [];
  let depth = 0;
  for (let at = open + "json!(".length; at < block.length; at++) {
    const c = block[at];
    if (c === "{" || c === "[" || c === "(") depth++;
    else if (c === "}" || c === "]" || c === ")") { depth--; if (depth === 0) break; }
    else if (c === '"' && depth === 1) {
      const end = block.indexOf('"', at + 1);
      const key = block.slice(at + 1, end);
      if (/^\s*:/.test(block.slice(end + 1))) fields.push(key);
      at = end;
    } else if (c === '"') at = block.indexOf('"', at + 1);
  }
  return fields;
}

describe("the window's MCP tools and the page", () => {
  it("reads the tools from the server's source", () => {
    expect(windowTools.length).toBeGreaterThan(10);
    expect(windowTools.some((tool) => tool.name === "ui_navigate")).toBe(true);
  });

  it("every command a tool asks for is answered by the page", () => {
    const unanswered = windowTools.filter((tool) => !pageCommands.has(tool.command) && !BUILT_IN_COMMANDS.includes(tool.command));
    expect(unanswered).toEqual([]);
  });

  it("every command the page answers is a tool's", () => {
    const asked = new Set(windowTools.map((tool) => tool.command));
    expect([...pageCommands].filter((command) => !asked.has(command))).toEqual([]);
    expect(BUILT_IN_COMMANDS.filter((command) => !asked.has(command))).toEqual([]);
  });

  it("ui_navigate takes the mode it opens", () => {
    expect(schemaFields(WINDOW_TOOLS, "ui_navigate")).toEqual(["view"]);
  });

  it("the editor's tools take what the page reads", () => {
    expect(schemaFields(WINDOW_TOOLS, "editor_open")).toEqual(["pid"]);
    expect(schemaFields(WINDOW_TOOLS, "editor_state")).toEqual([]);
    expect(schemaFields(WINDOW_TOOLS, "editor_select")).toEqual(["id"]);
    expect(schemaFields(WINDOW_TOOLS, "editor_propose_edits")).toEqual(["plan_id", "editor_token", "base_rev", "edits"]);
    expect(windowTools.filter(tool => tool.command === "editor_propose_edits")).toEqual([
      { name: "editor_propose_edits", command: "editor_propose_edits" },
    ]);
  });
});

it("posts only editor and player fields, never raw legacy objects, actions or thrown details", async () => {
  const marker = "private-wire-329";
  const legacy = { performance: { reading_revisions: [{ records: [{ ipa: marker, token: marker }] }] } };
  const block = { id: "b1", speaker: "Ada", text: "word word\r\n漢字", state: "ready", hidden: false, active: 2 };
  const raw = {
    name: "Example", kind: marker, pid: marker, selected: ["b1", legacy], playing: "b1", voicing: false,
    blocks: [{ ...block, ...legacy, takes: [2, legacy], toJSON: () => marker }],
    ...legacy,
  };
  const state = vi.fn<OpenEditor["state"]>(() => raw);
  const player = { playing: "b1", take: 2, paused: false, queued: ["b2"], position: 0, volume: 1, rate: 1 };
  const proposeEdits = vi.fn<NonNullable<OpenEditor["proposeEdits"]>>(() => { throw new Error(marker); });
  function Editor({ kind = "speech" }: { kind?: OpenEditor["kind"] }) {
    usePublishEditor({
      kind, pid: "project", state, proposeEdits, select: () => true,
      player: {
        state: () => ({ ...player, ...legacy, queued: ["b2", legacy] }),
        play: vi.fn(), seek: vi.fn(), pause: vi.fn(), set: vi.fn(),
      },
    });
    return createElement(BridgeHost);
  }

  const replies: string[] = [];
  const actions: unknown[] = [];
  let send!: (event: { data: string }) => Promise<void>;
  const listen = (event: Event) => actions.push((event as CustomEvent).detail);
  const originalError = console.error;
  const originalWarn = console.warn;
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("EventSource", class {
    set onmessage(handler: typeof send) { send = handler; }
  });
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    if (url.endsWith("/mcp/window/result")) replies.push(String(init.body));
    return new Response(null, { status: 204 });
  });
  const root = createRoot(document.body.appendChild(document.createElement("div")));
  window.addEventListener(AGENT_ACTION, listen);
  try {
    startBridge();
    await send({ data: JSON.stringify({ window: 3 }) });
    await act(async () => { root.render(createElement(Editor)); });
    async function answer(command: string, args = {}) {
      const id = String(replies.length);
      await act(async () => { await send({ data: JSON.stringify({ window: 3, id, command, args }) }); });
      const reply = JSON.parse(replies.at(-1)!);
      expect(reply.id).toBe(id);
      return reply;
    }
    expect((await answer("editor_state")).result).toEqual({
      mode: "speech", open: { kind: "speech", pid: "project", name: "Example", selected: ["b1"], playing: "b1", voicing: false, blocks: [{ ...block, takes: [2] }] },
    });
    expect((await answer("player_state")).result).toEqual({ voice: null, editor: { kind: "speech", pid: "project", ...player } });
    expect((await answer("editor_select", { id: "b1" })).result).toEqual({ selected: "b1", pid: "project" });
    expect((await answer("editor_select", { id: legacy })).error).toContain("must be text");
    const prose = ["Three steps: start, turn, finish.", "Records: Jazz Collection"];
    const sensitive = [
      'records: [{"text":"private-wire-329"}]', 'steps: ["private-wire-329"]',
      JSON.stringify({ entries: marker }), JSON.stringify(JSON.stringify({ records: marker })),
      "token: " + marker, "ipa=" + marker, "performance: " + marker,
    ];
    state.mockReturnValueOnce({ lines: [...prose, ...sensitive].map((text) => ({ text })) });
    expect((await answer("editor_state")).result.open.lines).toEqual([
      ...prose.map((text) => ({ text })), ...sensitive.map(() => ({ text: "" })),
    ]);
    state.mockReturnValueOnce({ lines: [{ id: "l1", start: 0, end: 1, text: JSON.stringify(legacy), ...legacy }], selected_words: 1 });
    expect((await answer("editor_state")).result.open.lines).toEqual([{ id: "l1", start: 0, end: 1, text: "" }]);
    state.mockImplementationOnce(() => { throw new Error(marker); });
    expect((await answer("editor_state")).error).toContain("editor_state");
    state.mockImplementationOnce(() => { throw { toString: () => marker }; });
    expect((await answer("editor_state")).error).toContain("editor_state");
    expect(actions).toContainEqual({ command: "editor_select", args: {} });
    expect(JSON.stringify({ replies, actions })).not.toMatch(/private-wire-329|performance|reading_revisions|records|token|ipa/);
    expect(raw.blocks[0].performance).toBe(legacy.performance);
    const command = "editor_propose_edits";
    const coordinates = { editor_token: marker, base_rev: 7 };
    state.mockReturnValue(coordinates);
    const edit = { chapter_id: "c", block_id: "b1", start: 0, end: 4, before: "word", after: marker };
    const plan = { plan_id: "p1", ...coordinates, edits: [edit] };
    for (const extra of [{ pid: "other" }, { apply: true }, { action: "accept" }, { edits: [{ ...edit, approve: true }] },
      { edits: [] }, { edits: [{ ...edit, start: 0.5 }] }]) {
      expect((await answer(command, { ...plan, ...extra })).error).toBeTruthy();
    }
    for (const unavailable of [{}, { base_rev: 7 }, { editor_token: marker }, { ...coordinates, base_rev: -1 }]) {
      state.mockReturnValueOnce(unavailable);
      expect((await answer(command, plan)).error).toContain("edit_proposal_unavailable");
    }
    for (const stale of [{ base_rev: 8 }, { editor_token: "old" }]) {
      expect((await answer(command, { ...plan, ...stale })).error).toContain("stale_edit_proposal");
    }
    expect(proposeEdits).not.toHaveBeenCalled();
    expect((await answer(command, plan)).error).toContain(command);
    expect(proposeEdits).toHaveBeenCalledWith(plan);
    await act(async () => { root.render(createElement(Editor, { kind: "listening" })); });
    expect((await answer(command, plan)).error).toContain(command);
    expect(proposeEdits).toHaveBeenCalledTimes(1);
    expect(JSON.stringify({ replies, actions })).not.toContain(marker);
  } finally {
    await act(async () => { root.unmount(); });
    window.removeEventListener(AGENT_ACTION, listen);
    console.error = originalError;
    console.warn = originalWarn;
    vi.unstubAllGlobals();
  }
});
