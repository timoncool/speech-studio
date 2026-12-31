import { act, createElement } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {} from "../src/i18next";
import type {} from "../src/locales/additions/mcpProfiles";
import type { CustomProfile, Profile, Profiles } from "../src/lib/mcpProfiles";
import translations from "../src/locales/additions/mcpProfiles.json";
import { mount } from "./support/mounted";

const origin = "http://127.0.0.1:49327";
vi.stubEnv("VITE_API", origin);
vi.stubGlobal("fetch", vi.fn().mockResolvedValue(new Response()));
const { default: AgentPanel } = await import("../src/components/AgentPanel");
const { default: i18n } = await import("../src/lib/i18n");
vi.unstubAllGlobals();
vi.unstubAllEnvs();
const t = i18n.getFixedT(i18n.language);
const ui = translations.en.mcpProfiles;

function profile(id: string, tools: string[], base: string | null = null, instructions = "Private notes"): Profile {
  return { id, base, tools, instructions, instruction_bytes: new TextEncoder().encode(instructions).length, schema_bytes: 458 };
}

const live = ["studio_read", "audio.play-now"];
const available = [...live, "studio_write", "studio_batch"];
const mine: CustomProfile = { id: "mine", base: "live", tools: [live[0]], instructions: "Read aloud" };
type Body = { revision: string; default: string; custom: CustomProfile[] };
let state: Profiles;
let writes: Body[];
let pending: Promise<Response> | undefined;
const clipboard = vi.fn<(value: string) => Promise<void>>();

function deferRead() {
  let finish!: (response: Response) => void;
  pending = new Promise<Response>(resolve => { finish = resolve; });
  return () => finish(Response.json(state));
}

async function transport(address: string, init: RequestInit) {
  if (address === origin + "/engine/capabilities") return Response.json({ selection: { assistant: "agent" } });
  if (address === origin + "/mcp/status") return Response.json({ agent_connected: true, window_open: true });
  if (address !== origin + "/mcp/profiles") throw new Error(address);
  if (init.method === "PUT") writes.push(JSON.parse(String(init.body)));
  if (pending) {
    const next = pending;
    pending = undefined;
    return next;
  }
  if (init.method === "PUT") {
    const body = writes[writes.length - 1];
    if (body.revision !== state.revision) return Response.json({ error: "profiles_changed", detail: "revision" }, { status: 409 });
    state = {
      ...state, revision: state.revision + "x", default: body.default,
      profiles: [...state.profiles.filter(p => p.base === null),
        ...body.custom.map(p => profile(p.id, p.tools, p.base, p.instructions))],
    };
  }
  return Response.json(state);
}

beforeEach(() => {
  state = {
    revision: "r1", default: "live", available: [...available],
    profiles: [profile("full", available), profile("live", live),
      profile(mine.id, mine.tools, mine.base, mine.instructions)],
  };
  writes = [];
  pending = undefined;
  clipboard.mockReset().mockResolvedValue(undefined);
  vi.spyOn(navigator.clipboard, "writeText").mockImplementation(clipboard);
  vi.stubGlobal("fetch", vi.fn(transport));
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function panel() {
  const mounted = await mount(createElement(AgentPanel));
  const container = mounted.container;
  const button = (label: string) => [...container.querySelectorAll("button")].find(b =>
    (b.getAttribute("aria-label") || b.textContent) === label)!;
  const click = (label: string) => act(async () => button(label).click());
  const dialog = () => container.querySelector<HTMLElement>('[role="alertdialog"]');
  const dialogButton = (label: string) => [...dialog()!.querySelectorAll("button")]
    .find(control => control.textContent === label)!;
  const escape = () => act(async () => {
    document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  });
  const select = (label: string) => [...container.querySelectorAll("label")]
    .find(el => el.firstChild?.textContent === label)!.querySelector("select")!;
  const choose = (label: string, value: string) => act(async () => {
    const input = select(label);
    input.value = value;
    input.dispatchEvent(new Event("change", { bubbles: true }));
    expect(input.value).toBe(value);
  });
  const editor = () => container.querySelector("textarea")!;
  const enter = (value: string) => act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(editor(), value);
    editor().dispatchEvent(new Event("input", { bubbles: true }));
  });
  const copy = async (label: string) => {
    const before = clipboard.mock.calls.length;
    await click(t("mcpProfiles.copy", { label }));
    expect(clipboard).toHaveBeenCalledTimes(before + 1);
    const value = clipboard.mock.calls[before][0];
    expect(container.querySelector(`pre[aria-label="${label}"]`)?.textContent).toBe(value);
    return value;
  };
  return { ...mounted, button, click, dialog, dialogButton, escape, select, choose, editor, enter, copy };
}

describe("AgentPanel MCP connections", () => {
  it.each([320, 1280])("copies only the selected client's settings with labelled controls at %i px", async width => {
    vi.stubGlobal("innerWidth", width);
    const p = await panel();
    const url = origin + "/mcp";
    expect(p.container.textContent).toContain(t("mcpProfiles.default", { id: "live" }));
    expect(p.select(ui.target).value).toBe("");
    expect(p.select(ui.client).closest(".grid")?.classList.contains("grid-cols-1")).toBe(true);
    expect(p.select(ui.target).closest(".grid")?.classList.contains("sm:grid-cols-2")).toBe(true);
    expect(p.container.querySelector('input[name="assistant"]:checked')).not.toBeNull();
    expect(clipboard).not.toHaveBeenCalled();
    expect(await p.copy(t("agent.address"))).toBe(url);
    expect(JSON.parse(await p.copy(ui.claude))).toEqual({ mcpServers: { "speech-studio": { type: "http", url } } });
    await p.choose(ui.view, "full");
    await p.choose(ui.target, "live");
    const selected = url + "?profile=live";
    expect(await p.copy(t("mcpProfiles.cli", { client: "Claude Code" })))
      .toBe(`claude mcp add --transport http speech-studio "${selected}"`);
    expect(JSON.parse(await p.copy(ui.claude))).toEqual({ mcpServers: { "speech-studio": { type: "http", url: selected } } });
    await p.choose(ui.client, "cursor");
    expect(JSON.parse(await p.copy(ui.cursor))).toEqual({ mcpServers: { "speech-studio": { url: selected } } });
    expect(p.container.textContent).not.toContain("--transport");
    await p.choose(ui.client, "opencode");
    const expected = {
      mcp: { servers: { "speech-studio": { type: "remote", url: selected, oauth: false } } },
      permissions: [
        { action: "speech-studio_*", resource: "*", effect: "deny" },
        { action: "speech-studio_studio_read", resource: "*", effect: "ask" },
        { action: "speech-studio_audio_play-now", resource: "*", effect: "ask" },
      ],
    };
    expect(JSON.parse(await p.copy(ui.opencode))).toEqual(expected);
    await p.choose(ui.target, "");
    expected.mcp.servers["speech-studio"].url = url;
    expect(JSON.parse(await p.copy(ui.opencode))).toEqual(expected);
    expect(writes).toEqual([]);
    expect(vi.mocked(fetch).mock.calls.map(([address]) => address)).not.toContain(origin + "/engine/select");
  });

  it("updates default client settings without changing the pinned tool set", async () => {
    const p = await panel();
    await p.choose(ui.view, mine.id);
    await p.click(ui.makeDefault);
    const url = origin + "/mcp";
    expect(JSON.parse(await p.copy(ui.claude)).mcpServers["speech-studio"].url).toBe(url);
    await p.choose(ui.client, "cursor");
    expect(JSON.parse(await p.copy(ui.cursor)).mcpServers["speech-studio"].url).toBe(url);
    await p.choose(ui.client, "opencode");
    const short = JSON.parse(await p.copy(ui.opencode));
    expect(short.mcp.servers["speech-studio"].url).toBe(url);
    expect(short.permissions).toEqual([
      { action: "speech-studio_*", resource: "*", effect: "deny" },
      { action: "speech-studio_studio_read", resource: "*", effect: "ask" },
    ]);
    await p.choose(ui.target, mine.id);
    await p.choose(ui.view, "live");
    await p.click(ui.makeDefault);
    const pinned = JSON.parse(await p.copy(ui.opencode));
    expect(pinned.mcp.servers["speech-studio"].url).toBe(url + "?profile=mine");
    expect(pinned.permissions).toEqual(short.permissions);
    await p.choose(ui.target, "");
    expect(JSON.parse(await p.copy(ui.opencode)).permissions).toEqual([
      ...short.permissions,
      { action: "speech-studio_audio_play-now", resource: "*", effect: "ask" },
    ]);
  });

  it.each(["audio_play-now", "read*", "what?", "[abc]"])("refuses ambiguous actions: %s", async name => {
    state.available.push(name);
    if (name !== "audio_play-now") state.profiles[1].tools = [name];
    const p = await panel();
    await p.choose(ui.client, "opencode");
    expect(p.container.textContent).toContain(ui.noRules);
    expect(p.button(t("mcpProfiles.copy", { label: ui.opencode }))).toBeUndefined();
  });

  it("keeps the plain connection on a missing route, retries and reports clipboard failures", async () => {
    pending = Promise.resolve(new Response("missing", { status: 404 }));
    const p = await panel();
    expect(p.container.textContent).toContain(ui.unavailable);
    expect(await p.copy(t("agent.address"))).toBe(origin + "/mcp");
    await p.choose(ui.client, "opencode");
    expect(p.container.textContent).toContain(ui.noRules);
    await p.click(ui.reload);
    clipboard.mockRejectedValueOnce(new Error("denied"));
    await p.copy(ui.opencode);
    expect(p.container.textContent).toContain(ui.clipboard);
    await p.copy(ui.opencode);
    expect(p.container.textContent).not.toContain(ui.clipboard);
  });

  it("does not overwrite a selection during reload or accept a late response after unmount", async () => {
    const p = await panel();
    const first = deferRead();
    await p.click(ui.reload);
    await p.choose(ui.target, "mine");
    await p.choose(ui.view, "full");
    await act(async () => first());
    expect(p.select(ui.view).value).toBe("full");
    expect(await p.copy(t("agent.address"))).toBe(origin + "/mcp?profile=mine");
    const late = deferRead();
    await p.click(ui.reload);
    await p.unmount();
    await act(async () => late());
    expect(p.container.childElementCount).toBe(0);
    expect(writes).toEqual([]);
  });
});

describe("AgentPanel MCP profiles", () => {
  it("clones a built-in, validates locally, focuses the draft and sends the complete replacement", async () => {
    const p = await panel();
    await p.choose(ui.view, "full");
    await p.click(ui.clone);
    expect(p.editor().labels![0].textContent).toBe(ui.draft);
    expect(JSON.parse(p.editor().value)).toEqual({
      id: "", base: "full", tools: [...live, "studio_write"], instructions: "Private notes",
    });
    expect(p.container.textContent).toContain("studio_write");
    expect(p.container.textContent).not.toContain("458");
    const custom = { ...mine, id: "read-2", instructions: "音声" };
    for (const invalid of [
      "{", { url: "https://invalid.test" }, { id: "Bad" }, { id: "live" }, { id: "mine" }, { id: "2read" },
      { base: "mine" }, { base: null }, { tools: [1] }, { tools: [] }, { tools: ["missing"] },
      { tools: [live[0], live[0]] }, { tools: ["studio_batch"] }, { instructions: 1 }, { instructions: " " },
      { instructions: "C:\\private\\file.txt" }, { instructions: "run ${command}" },
      { instructions: "Read C:\\private\\file.txt" }, { instructions: "Read /private/file" },
      { instructions: "pwsh.exe script" }, { instructions: "Read %ПАПКА%" },
    ]) {
      await p.enter(typeof invalid === "string" ? invalid : JSON.stringify({ ...custom, ...invalid }));
      p.button(ui.save).focus();
      await p.click(ui.save);
      expect(document.activeElement).toBe(p.editor());
      expect(p.editor().getAttribute("aria-invalid")).toBe("true");
      expect(writes).toEqual([]);
    }
    await p.enter(JSON.stringify(custom));
    await p.click(ui.save);
    expect(writes).toEqual([{ revision: "r1", default: "live", custom: [mine, custom] }]);
    expect(p.select(ui.view).value).toBe("read-2");
    expect(p.container.textContent).toContain(t("mcpProfiles.sizes", { tools: "1", instructions: "6", schemas: "458" }));
    await p.click(ui.makeDefault);
    expect(writes[1]).toEqual({ revision: "r1x", default: "read-2", custom: [mine, custom] });
    expect(p.button(ui.remove)).toBeUndefined();
    expect(await p.copy(t("agent.address"))).toBe(origin + "/mcp");
  });

  it("cancels with Escape or button and requires confirmation to delete", async () => {
    const p = await panel();
    await p.choose(ui.view, "mine");
    await p.choose(ui.target, "mine");
    await p.click(ui.edit);
    await p.enter("{}");
    await act(async () => {
      p.editor().dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });
    expect(p.editor()).toBeNull();
    await p.click(ui.edit);
    expect(JSON.parse(p.editor().value)).toEqual(mine);
    await p.click(t("common.cancel"));
    await p.click(ui.remove);
    expect(p.dialog()?.textContent).toContain(t("mcpProfiles.confirmDelete", { id: "mine" }));
    expect(document.activeElement).toBe(p.dialogButton(t("common.cancel")));
    expect(p.dialogButton(ui.remove).disabled).toBe(false);
    expect(writes).toEqual([]);
    await act(async () => p.dialogButton(t("common.cancel")).click());
    expect(p.dialog()).toBeNull();
    await p.click(ui.remove);
    await p.escape();
    expect(p.dialog()).toBeNull();
    await p.click(ui.remove);
    expect(writes).toEqual([]);
    const remove = p.dialogButton(ui.remove);
    await act(async () => {
      remove.click();
      remove.click();
    });
    expect(p.dialog()).toBeNull();
    expect(writes).toEqual([{ revision: "r1", default: "live", custom: [] }]);
    expect(p.container.textContent).toContain(ui.missing);
    expect(p.button(t("mcpProfiles.copy", { label: ui.claude }))).toBeUndefined();
  });

  it("keeps both editors' work on conflict, reloads and asks before replacing concurrent changes", async () => {
    const a = await panel();
    const b = await panel();
    for (const p of [a, b]) {
      await p.choose(ui.view, "mine");
      await p.click(ui.edit);
    }
    const other = { ...mine, instructions: "New instructions" };
    const local = { ...mine, instructions: "Local draft" };
    await a.enter(JSON.stringify(other));
    await b.enter(JSON.stringify(local));
    await a.click(ui.save);
    await a.choose(ui.view, "live");
    await a.click(ui.clone);
    const added = { ...mine, id: "foreign" };
    await a.enter(JSON.stringify(added));
    await a.click(ui.save);
    await a.click(ui.makeDefault);
    await b.click(ui.save);
    expect(b.container.textContent).toContain(ui.conflict);
    expect(b.button(ui.save).disabled).toBe(true);
    await b.click(ui.reload);
    expect(b.editor().value).toBe(JSON.stringify(local));
    expect(b.container.textContent).toContain(other.instructions);
    await b.click(ui.save);
    expect(b.dialog()?.textContent).toContain(ui.overwrite);
    expect(writes).toHaveLength(4);
    await b.escape();
    expect(b.dialog()).toBeNull();
    expect(b.editor().value).toBe(JSON.stringify(local));
    await b.click(ui.save);
    await act(async () => b.dialogButton(t("common.cancel")).click());
    expect(b.editor().value).toBe(JSON.stringify(local));
    await b.click(ui.save);
    expect(writes).toHaveLength(4);
    await act(async () => b.dialogButton(ui.save).click());
    expect(b.dialog()).toBeNull();
    expect(writes).toHaveLength(5);
    expect(writes[4]).toEqual({ revision: "r1xxx", default: "foreign", custom: [added, local] });
  });

  it("preserves a rejected draft through a network outage and retries without leaking server text", async () => {
    const p = await panel();
    await p.choose(ui.view, "mine");
    await p.click(ui.edit);
    const text = JSON.stringify({ ...mine, instructions: "Revised" });
    await p.enter(text);
    pending = Promise.resolve(Response.json({ error: "invalid_profile", detail: "private" }, { status: 400 }));
    await p.click(ui.save);
    expect(p.container.textContent).toContain(ui.rejected);
    expect(p.container.textContent).not.toContain("private");
    expect(document.activeElement).toBe(p.editor());
    pending = Promise.reject(new TypeError("offline"));
    await p.click(ui.save);
    expect(p.container.textContent).toContain(ui.unavailable);
    await p.click(ui.reload);
    expect(p.editor().value).toBe(text);
    await p.click(ui.save);
    expect(p.editor()).toBeNull();
    expect(state.profiles[2].instructions).toBe("Revised");
  });

  it("only resets explicitly against the revision of the damaged file", async () => {
    state.revision = "bad-file";
    pending = Promise.resolve(Response.json({ error: "profiles_invalid", args: { revision: state.revision } }, { status: 409 }));
    const p = await panel();
    expect(p.container.textContent).toContain(ui.corrupt);
    await p.click(ui.reset);
    expect(writes).toEqual([]);
    expect(p.dialog()?.textContent).toContain(ui.confirmReset);
    await p.escape();
    expect(p.dialog()).toBeNull();
    await p.click(ui.reset);
    await act(async () => p.dialogButton(t("common.cancel")).click());
    expect(p.dialog()).toBeNull();
    await p.click(ui.reset);
    expect(writes).toEqual([]);
    await act(async () => p.dialogButton(ui.reset).click());
    expect(p.dialog()).toBeNull();
    expect(writes).toEqual([{ revision: "bad-file", default: "full", custom: [] }]);
    expect(p.select(ui.view).value).toBe("full");
    expect(p.container.textContent).not.toContain(ui.corrupt);
  });

  it("does not reuse a confirmation after another editor changes the revision", async () => {
    const p = await panel();
    const other = await panel();
    await p.choose(ui.view, "mine");
    await p.click(ui.remove);
    expect(p.dialog()?.textContent).toContain(t("mcpProfiles.confirmDelete", { id: "mine" }));
    expect(writes).toEqual([]);
    await other.choose(ui.view, "full");
    await other.click(ui.makeDefault);
    await act(async () => p.dialogButton(ui.remove).click());
    expect(p.dialog()).toBeNull();
    expect(p.container.textContent).toContain(ui.conflict);
    expect(state.profiles.some(profile => profile.id === "mine")).toBe(true);
    await p.click(ui.reload);
    expect(p.dialog()).toBeNull();
    expect(writes).toHaveLength(2);
    expect(state.default).toBe("full");
  });
});
