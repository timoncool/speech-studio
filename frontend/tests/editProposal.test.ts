import { act, createElement } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import { block, project } from "./support/factories";
import { resetProjectRevisions } from "../src/lib/api";
import { openEditor, publicCommandResult, usePublishEditor, type EditProposal } from "../src/lib/editorBridge";
import { useEditProposal } from "../src/lib/editProposal";
import { useSpeechProject } from "../src/lib/useSpeechProject";
import { speechApi } from "../src/lib/speech";
import Dialog from "../src/components/speech/EditProposal";
import BridgeHost from "../src/components/BridgeHost";
import { startBridge } from "../src/lib/mcpBridge";

vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key }, DUB_LANGS: [] }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key, i18n: { language: "ru" } }) }));
vi.mock("../src/lib/followJob", () => ({ followJob: async () => ({
  plan_id: "sample", paid: false, missing: 1,
  scenes: [{ chapter_id: "c", items: [{ block_id: "a", voice: null, hit: false, file: "test.flac" }] }],
}) }));

afterEach(() => {
  vi.unstubAllGlobals();
  resetProjectRevisions();
});

const prefix = "x".repeat(160) + "😀\r\n";
const original = prefix + "one one";

async function setup() {
  let book = project([block("prev", "preceding"), block("a", original), block("next", "following"),
    block("hidden", "one", [], { hidden: true }), block("locked", "one", [], { pinned: 1 })]);
  const writes: string[] = [];
  const control = { revision: 7, wait: Promise.resolve(), previews: [] as Record<string, string>[] };
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    const path = new URL(url).pathname;
    if (path.endsWith("/review")) return Response.json({ snapshot: "snapshot", revision: control.revision });
    if (path.endsWith("/candidates")) {
      const { audition } = JSON.parse(String(init.body));
      control.previews.push(audition.preview_text);
      await control.wait;
      if (audition.stage === "render") return Response.json({ job_id: "sample" });
      return Response.json({ plan_id: "sample", paid: false, missing: 1,
        scenes: [{ chapter_id: "c", items: [{ block_id: "a", voice: null, hit: false }] }] });
    }
    if (!["/projects/book", "/projects/other"].includes(path)) throw new Error(path);
    if (init.method === "PUT") {
      writes.push(new Headers(init.headers).get("x-project-rev")!);
      book = JSON.parse(String(init.body));
      control.revision++;
    }
    return Response.json(book, { headers: { "x-project-rev": String(control.revision) } });
  });
  let writer!: ReturnType<typeof useSpeechProject>;
  function Editor({ pid }: { pid: string }) {
    writer = useSpeechProject(pid);
    const { project, edit, isDiagnosticCurrent, flushStrict } = writer;
    const proposal = useEditProposal({ pid, project, ready: isDiagnosticCurrent, canAssign: () => true,
      edit: (change, separate) => edit(change, undefined, separate), flushStrict });
    usePublishEditor({
      kind: "speech", pid, state: () => ({ ...proposal.coordinates() }), proposeEdits: proposal.proposeEdits,
      select: () => false, player: { state: () => ({}), play: vi.fn(), pause: vi.fn(), seek: vi.fn(), set: vi.fn() },
    });
    return proposal.dialog && createElement(Dialog, proposal.dialog);
  }
  const ui = await mount(createElement(Editor, { pid: "book" }));
  const editor = openEditor()!;
  const plan: EditProposal = {
    plan_id: "p1", editor_token: String(editor.state().editor_token), base_rev: 7,
    edits: [163, 167].map(start => ({ chapter_id: "c", block_id: "a", start, end: start + 3, before: "one", after: "two!" })),
  };
  const submit = () => act(async () => {
    expect(editor.proposeEdits!(plan)).toEqual({ plan_id: "p1", status: "pending", count: 2 });
  });
  const button = (key: string) => Array.from(ui.container.querySelectorAll("button")).find(item => item.textContent === key)!;
  const click = (key: string) => act(async () => {
    const event = new MouseEvent("click", { bubbles: true });
    Object.defineProperty(event, "isTrusted", { value: true });
    button(key).dispatchEvent(event);
  });
  return { ...ui, editor, plan, submit, control, writes, click, button, writer: () => writer,
    text: () => book.chapters[0].blocks[1].text, switchTo: (pid: string) => ui.rerender(createElement(Editor, { pid })) };
}

it("shows one pending plan over the window bridge and refuses replay after a manual decision", async () => {
  const ui = await setup();
  await mount(createElement(BridgeHost));
  const projectFetch = fetch;
  const replies: string[] = [];
  let send!: (event: { data: string }) => Promise<void>;
  vi.stubGlobal("EventSource", class {
    set onmessage(handler: typeof send) { send = handler; }
  });
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    const path = new URL(url).pathname;
    if (path === "/mcp/window/result") replies.push(String(init.body));
    else if (path !== "/mcp/window/focus") return projectFetch(url, init);
    return new Response(null, { status: 204 });
  });
  const error = console.error;
  const warn = console.warn;
  try {
    startBridge();
    await send({ data: JSON.stringify({ window: 4 }) });
    async function answer(command: string, args = {}) {
      const id = String(replies.length);
      await act(async () => { await send({ data: JSON.stringify({ window: 4, id, command, args }) }); });
      const reply = JSON.parse(replies.at(-1)!);
      expect(reply.id).toBe(id);
      return reply;
    }
    const { open } = (await answer("editor_state")).result;
    expect(open).toMatchObject({ kind: "speech", pid: "book", editor_token: ui.plan.editor_token, base_rev: 7 });
    const submit = () => answer("editor_propose_edits", ui.plan);
    const literal = 'Use {"x":1} here.';
    const preview = await answer("editor_propose_edits", {
      ...ui.plan, plan_id: "literal1", edits: [{ ...ui.plan.edits[0], after: literal }],
    });
    expect(JSON.parse(preview.result.text)).toEqual({ plan_id: "literal1", status: "pending", count: 1 });
    expect(ui.container.textContent).toContain(literal);
    await ui.click("common.cancel");
    expect(ui.writes).toEqual([]);
    const receipt = (await submit()).result;
    expect(receipt).toEqual({ text: JSON.stringify({ plan_id: "p1", status: "pending", count: 2 }) });
    expect((await submit()).error).toBeTruthy();
    expect(ui.container.querySelectorAll("dialog")).toHaveLength(1);
    await act(async () => ui.button("idea16.apply").click());
    expect(ui.writes).toEqual([]);
    await ui.click("idea16.apply");
    expect((await submit()).error).toBeTruthy();
    expect(ui.writes).toEqual(["7"]);
    expect(ui.text()).toBe(prefix + "two! two!");
    await act(async () => ui.writer().edit(draft => {
      draft.chapters[0].blocks[1].text = "manual";
      return draft;
    }));
    expect((await answer("editor_state")).result.open).not.toHaveProperty("base_rev");
    expect((await submit()).error).toContain("edit_proposal_unavailable");
    await act(async () => ui.writer().flushStrict());
    expect((await submit()).error).toContain("stale_edit_proposal");
    expect(ui.text()).toBe("manual");
  } finally {
    console.error = error;
    console.warn = warn;
  }
});

it("reviews full scalar ranges, refuses synthetic approval, applies once and undoes together", async () => {
  const ui = await setup();
  await ui.submit();
  expect(ui.container.textContent).toContain("preceding");
  expect(ui.container.textContent).toContain("following");
  expect(ui.container.textContent).toContain("two! two!");
  expect(() => ui.editor.proposeEdits!(ui.plan)).toThrow();
  await act(async () => ui.button("idea16.apply").click());
  expect(ui.writes).toEqual([]);
  await ui.click("idea16.apply");
  expect(ui.writes).toEqual(["7"]);
  expect(ui.text()).toBe(prefix + "two! two!");
  expect(ui.container.querySelector("dialog")).toBeNull();
  expect(() => ui.editor.proposeEdits!({ ...ui.plan, base_rev: 8 })).toThrow();
  await act(async () => ui.writer().undo());
  expect(ui.text()).toBe(original);
  expect(ui.writer().canUndo).toBe(false);
});

it("discards a late plan and previews only the included occurrence before confirming", async () => {
  const ui = await setup();
  await ui.submit();
  let release!: () => void;
  ui.control.wait = new Promise(resolve => { release = resolve; });
  await ui.click("idea01.plan");
  expect(ui.control.previews).toEqual([{ a: prefix + "two! two!" }]);
  await act(async () => ui.container.querySelector<HTMLInputElement>("input")!.click());
  await act(async () => release());
  expect(ui.button("idea01.render")).toBeUndefined();
  await ui.click("idea01.plan");
  expect(ui.control.previews.at(-1)).toEqual({ a: prefix + "one two!" });
  expect(ui.container.querySelector("audio")).toBeNull();
  await ui.click("idea01.render");
  expect(ui.container.querySelector("audio")?.src).toContain("/tries/test.flac");
  expect(ui.writes).toEqual([]);
  await ui.click("idea16.apply");
  expect(ui.text()).toBe(prefix + "one two!");
});

it("rejects invalid plans and consumes a cancelled id without changing the book", async () => {
  const ui = await setup();
  const first = ui.plan.edits[0];
  for (const edits of [[], [first, first], ...[
    { start: 164 }, { start: -1 }, { end: 167 }, { end: 165.5 }, { before: "ONE" }, { chapter_id: "x" },
    { block_id: "hidden", start: 0, end: 3 }, { block_id: "locked", start: 0, end: 3 }, { file: "audio" },
  ].map(fields => [{ ...first, ...fields }])]) {
    expect(() => ui.editor.proposeEdits!({ ...ui.plan, edits })).toThrow();
  }
  await ui.submit();
  await ui.click("common.cancel");
  expect(() => ui.editor.proposeEdits!(ui.plan)).toThrow();
  expect(ui.text()).toBe(original);
  expect(ui.writes).toEqual([]);
});

it("invalidates the old editor even after reopening the same pid", async () => {
  const ui = await setup();
  const propose = ui.editor.proposeEdits!;
  await ui.submit();
  await ui.switchTo("other");
  expect(ui.container.querySelector("dialog")).toBeNull();
  await ui.switchTo("book");
  expect(openEditor()!.state().editor_token).not.toBe(ui.plan.editor_token);
  expect(() => propose(ui.plan)).toThrow();
  expect(() => openEditor()!.proposeEdits!(ui.plan)).toThrow();
  expect(ui.writes).toEqual([]);
});

it("refuses a newer signed snapshot at the final click", async () => {
  const ui = await setup();
  await ui.submit();
  ui.control.revision++;
  await speechApi.get("book");
  await ui.click("idea16.apply");
  expect(ui.container.querySelector('[role="alert"]')).not.toBeNull();
  expect(ui.writes).toEqual([]);
});

it("preserves the user's intervening text", async () => {
  const ui = await setup();
  await ui.submit();
  await act(async () => ui.writer().edit(draft => {
    draft.chapters[0].blocks[1].text = "manual";
    return draft;
  }));
  await ui.click("idea16.apply");
  expect(ui.writes).toEqual([]);
  await act(async () => ui.writer().flushStrict());
  expect(ui.text()).toBe("manual");
});

it("publishes only the confirmed speech proposal coordinates", () => {
  const coordinates = { editor_token: "unique-session", base_rev: 7 };
  const state = (kind: string) => publicCommandResult("editor_state", {
    open: { kind, ...coordinates, edits: [{ before: "private" }] },
  });
  expect(state("speech")).toEqual({ open: { kind: "speech", ...coordinates } });
  expect(state("listening")).toEqual({ open: { kind: "listening" } });
});
