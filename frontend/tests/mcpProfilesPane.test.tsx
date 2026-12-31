import { act, createElement } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type {} from "../src/i18next";
import type {} from "../src/locales/additions/mcpProfiles";
import type { CustomProfile, Profile, Profiles } from "../src/lib/mcpProfiles";
import translations from "../src/locales/additions/mcpProfiles.json";
import { mount, unmountAll } from "./support/mounted";

const origin = "http://127.0.0.1:49328";
vi.stubEnv("VITE_API", origin);
vi.stubGlobal("fetch", vi.fn(async (url: string) => {
  if (url !== "/settings/ui-lang" && url !== origin + "/settings/ui-lang") throw new Error(url);
  return Response.json({});
}));
const { default: McpProfiles } = await import("../src/components/McpProfiles");
const { default: i18n } = await import("../src/lib/i18n");
vi.unstubAllGlobals();
vi.unstubAllEnvs();
const t = i18n.getFixedT("en");
const ui = translations.en.mcpProfiles;
const address = origin + "/mcp";

const live = ["studio_read", "audio.play-now"];
const available = [...live, "studio_write", "studio_batch"];
const original: CustomProfile = { id: "mine", base: "live", tools: [live[0]], instructions: "Read aloud" };
type Body = { revision: string; default: string; custom: CustomProfile[] };
let state: Profiles;
let calls: { url: string; method: string; body?: Body }[];
const clipboard = vi.fn<(value: string) => Promise<void>>();

function profile(id: string, tools: string[], base: string | null = null, instructions = "Private notes"): Profile {
  return { id, base, tools, instructions, instruction_bytes: new TextEncoder().encode(instructions).length, schema_bytes: 458 };
}

function seed() {
  state = {
    revision: "r1", default: "live", available: [...available],
    profiles: [profile("full", available), profile("live", live), profile(original.id, original.tools, original.base, original.instructions)],
  };
}

async function transport(url: string, init: RequestInit) {
  if (url !== address + "/profiles") throw new Error(`${init.method} ${url}`);
  const method = init.method || "GET";
  let body: Body | undefined;
  if (method === "PUT") {
    body = JSON.parse(String(init.body)) as Body;
    calls.push({ url, method, body });
    if (body.revision !== state.revision) return Response.json({ error: "profiles_changed", detail: "revision" }, { status: 409 });
    state = {
      revision: state.revision + "x", default: body.default, available: [...available],
      profiles: [profile("full", available), profile("live", live),
        ...body.custom.map(item => profile(item.id, item.tools, item.base, item.instructions))],
    };
  } else if (method === "GET") calls.push({ url, method });
  else throw new Error(`Unexpected ${method} ${url}`);
  return Response.json(state);
}

beforeEach(() => {
  seed();
  calls = [];
  clipboard.mockReset().mockResolvedValue(undefined);
  vi.spyOn(navigator.clipboard, "writeText").mockImplementation(clipboard);
  vi.stubGlobal("fetch", vi.fn(transport));
});

afterEach(async () => {
  await unmountAll();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function pane() {
  const mounted = await mount(createElement(McpProfiles));
  const { container } = mounted;
  const button = (label: string) => [...container.querySelectorAll<HTMLButtonElement>("button")]
    .find(item => item.getAttribute("aria-label") === label || item.textContent === label)!;
  const click = (label: string) => act(async () => button(label).click());
  const select = (label: string) => [...container.querySelectorAll("label")]
    .find(item => item.firstChild?.textContent === label)!.querySelector("select")!;
  const choose = (label: string, value: string) => act(async () => {
    const control = select(label);
    control.value = value;
    control.dispatchEvent(new Event("change", { bubbles: true }));
  });
  const editor = () => container.querySelector<HTMLTextAreaElement>("textarea")!;
  const enter = (value: string) => act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(editor(), value);
    editor().dispatchEvent(new Event("input", { bubbles: true }));
  });
  const copy = async (label: string) => {
    const before = clipboard.mock.calls.length;
    await click(t("mcpProfiles.copy", { label }));
    expect(clipboard).toHaveBeenCalledTimes(before + 1);
    return clipboard.mock.calls[before][0];
  };
  return { ...mounted, button, click, select, choose, editor, enter, copy };
}

it("creates a short profile, sets it default, reopens it and emits exact explicit/default client configs", async () => {
  const p = await pane();
  await p.choose(ui.view, "full");
  await p.click(ui.clone);
  const draft: CustomProfile = { id: "short", base: "full", tools: ["studio_read", "studio_write"], instructions: "Only concise project context." };
  await p.enter(JSON.stringify(draft));
  await p.click(ui.save);
  expect(calls.at(-1)).toEqual({ url: address + "/profiles", method: "PUT", body: {
    revision: "r1", default: "live", custom: [original, draft],
  } });
  await p.click(ui.makeDefault);
  expect(calls.at(-1)).toEqual({ url: address + "/profiles", method: "PUT", body: {
    revision: "r1x", default: "short", custom: [original, draft],
  } });

  await p.choose(ui.client, "cursor");
  const defaultConfig = JSON.parse(await p.copy(ui.cursor));
  expect(defaultConfig).toEqual({ mcpServers: { "speech-studio": { url: address } } });
  await p.choose(ui.target, "short");
  const explicitUrl = address + "?profile=short";
  expect(await p.copy(t("agent.address"))).toBe(explicitUrl);
  const explicitConfig = JSON.parse(await p.copy(ui.cursor));
  expect(explicitConfig).toEqual({ mcpServers: { "speech-studio": { url: explicitUrl } } });

  await p.unmount();
  const reopened = await pane();
  expect(reopened.container.textContent).toContain(t("mcpProfiles.default", { id: "short" }));
  expect(reopened.select(ui.view).value).toBe("short");
  expect(await reopened.copy(t("agent.address"))).toBe(address);
  expect(calls.filter(call => call.method === "PUT")).toHaveLength(2);
});

it("keeps an unsent draft across revision conflict and refuses URLs for a vanished explicit profile", async () => {
  const p = await pane();
  await p.choose(ui.view, "mine");
  await p.click(ui.edit);
  const draft: CustomProfile = { ...original, instructions: "Do not lose this unsent note." };
  const text = JSON.stringify(draft);
  await p.enter(text);
  state = { ...state, revision: "r2", profiles: state.profiles.map(item => item.id === "mine"
    ? profile("mine", original.tools, original.base, "Concurrent server edit") : item) };
  await p.click(ui.save);
  expect(p.container.textContent).toContain(ui.conflict);
  expect(p.editor().value).toBe(text);
  expect(calls.filter(call => call.method === "PUT")).toHaveLength(1);
  expect(calls.at(-1)?.body?.revision).toBe("r1");

  await p.click(ui.reload);
  expect(p.editor().value).toBe(text);
  expect(p.container.textContent).toContain("Concurrent server edit");
  expect(p.button(ui.save).disabled).toBe(false);
  expect(calls.filter(call => call.method === "PUT")).toHaveLength(1);

  await p.choose(ui.target, "mine");
  const addressField = () => Array.from(p.container.querySelectorAll("pre")).find(el => el.getAttribute("aria-label") === t("agent.address"));
  expect(addressField()?.textContent).toBe(address + "?profile=mine");
  state = { ...state, revision: "r3", profiles: state.profiles.filter(item => item.id !== "mine") };
  await p.click(ui.reload);
  expect(p.container.textContent).toContain(ui.missing);
  expect(addressField()).toBeUndefined();
  expect(p.button(t("mcpProfiles.copy", { label: t("agent.address") }))).toBeUndefined();
  expect(p.container.textContent).not.toContain("?profile=mine");
  expect(calls.filter(call => call.method === "PUT")).toHaveLength(1);
});
