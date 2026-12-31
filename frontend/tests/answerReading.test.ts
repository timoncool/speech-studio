import "./support/initialLanguage";
import { act, createElement } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import AssistantPanel from "../src/components/AssistantPanel";
import i18n from "../src/lib/i18n";
import { useChatStore, type ChatEntry } from "../src/lib/chat";
import { mount, unmountAll } from "./support/mounted";

const original = "См. [сайт](https://hidden.invalid/path)\n\n- 1 < 2\n- 3 > 2\n\nX5\n\n```js\ncode()";
const first: ChatEntry = { role: "assistant", id: "a", text: original, error: null,
  tools: [{ id: "tool", name: "private", args: { secret: true }, summary: "internal", state: "ok" }] };
const second = { ...first, id: "b", text: "Другой ответ" };
const engine = "supertonic";
const started = { session: "one", engine, voice: null, local_reading: true };
const local_reading = { engine, default_engine: false, voice: null, model_profile: null };
const start = vi.fn(async () => Response.json(started));
const send = vi.fn(async () => Response.json({ voicing: 1 }));
const writes: unknown[] = [];
let chosen: string;
let voice: string | null;
let params: unknown;

beforeEach(() => {
  chosen = engine;
  voice = null;
  params = null;
  writes.length = 0;
  start.mockClear();
  send.mockClear();
  useChatStore.setState({ entries: [first, second], recipient: "agent", busy: false });
  vi.stubGlobal("EventSource", class { close = vi.fn(); });
  vi.stubGlobal("fetch", vi.fn<typeof fetch>(async (url, init) => {
    const path = new URL(String(url), location.href).pathname.slice(1);
    const method = init?.method || "GET";
    if (method !== "GET") writes.push([method, path, init?.body ? JSON.parse(String(init.body)) : null]);
    if (path === "chat/models") return Response.json({ assistant: "agent", agent_connected: true, agent_polling: true, models: [], default: null, has_key: false });
    if (path === "engines") return Response.json({ engines: [{ id: chosen, name: chosen, unavailable: null }] });
    if (path === "speech/say/voice" && method === "GET") return Response.json({ engine: chosen, voice, params });
    if (path === "speech/say" && method === "POST") return start();
    if (/^speech\/say\/(one|two)$/.test(path)) {
      if (method === "DELETE") return Response.json({ stopped: path.split("/").at(-1) });
      if (method === "POST") return send();
    }
    throw new Error(String(url));
  }));
});

afterEach(async () => {
  await unmountAll();
  vi.unstubAllGlobals();
  localStorage.removeItem("speech-studio:chat");
});

async function panel() {
  const view = await mount(createElement(AssistantPanel, { onClose: vi.fn() }));
  const buttons = () => Array.from(view.container.querySelectorAll<HTMLButtonElement>('[aria-live] button'));
  return { ...view, buttons, click: async (index = 0) => act(async () => buttons()[index]!.click()) };
}

it.each(["markdown", "literal"])("reads only the selected raw answer on demand (%s)", async mode => {
  const entries: ChatEntry[] = [{ ...first, role: "user", id: "user" }, first,
    { ...first, id: "empty", text: " " }, { ...first, id: "error", error: "failed" },
    { ...first, id: "partial" }];
  useChatStore.setState({ entries, busy: true });
  const view = await panel();
  expect(writes).toEqual([]);
  expect(view.buttons()).toHaveLength(1);
  const select = view.container.querySelector<HTMLSelectElement>(`select[aria-label="${i18n.t("idea14.mode")}"]`)!;
  await act(async () => {
    select.value = mode;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(writes).toEqual([]);
  await view.click();
  expect(writes).toEqual([["POST", "speech/say", { reading: mode, local_reading }], ["POST", "speech/say/one", { text: original, end: true }]]);
  expect(view.container.textContent).toContain("https://hidden.invalid/path");
  expect(useChatStore.getState().entries).toBe(entries);
  expect(entries[1]!.text).toBe(original);
  await view.click();
  expect(writes.at(-1)).toEqual(["DELETE", "speech/say/one", null]);
});

it.each(["stop", "switch", "clear", "unmount"])("retires a late start after %s", async action => {
  let finish!: (value: Response) => void;
  start.mockImplementationOnce(() => new Promise<Response>(resolve => { finish = resolve; }));
  const view = await panel();
  await view.click();
  expect(start).toHaveBeenCalledOnce();
  if (action === "unmount") await view.unmount();
  else if (action === "clear") await act(async () => useChatStore.getState().clear());
  else if (action === "switch") {
    start.mockResolvedValueOnce(Response.json({ ...started, session: "two" }));
    await view.click(1);
  } else await view.click();
  await act(async () => finish(Response.json(started)));
  expect(writes).toContainEqual(["DELETE", "speech/say/one", null]);
  expect(send).toHaveBeenCalledTimes(action === "switch" ? 1 : 0);
  if (action === "switch") expect(writes).toContainEqual(["POST", "speech/say/two", { text: second.text, end: true }]);
});

it("cancels two clicks in the same render before dispatching text", async () => {
  const view = await panel();
  const button = view.buttons()[0]!;
  await act(async () => {
    button.click();
    button.click();
  });
  expect(writes).toEqual([]);
});

it.each(["openrouter", "unknown"])("blocks %s before start", async id => {
  chosen = id;
  const view = await panel();
  expect(view.buttons()[0]!.disabled).toBe(true);
  expect(writes).toEqual([]);
});

it.each(["voice", "profile", "cloud"])("rejects a changed %s before opening a session", async change => {
  const view = await panel();
  if (change === "voice") voice = "other";
  if (change === "profile") params = { model_profile: { route_id: "other", session: {}, request: {} } };
  if (change === "cloud") chosen = "google";
  await view.click();
  expect(writes).toEqual([]);
  expect(view.container.querySelector('[role="alert"]')).toBeTruthy();
});

it("does not submit text if another window selects cloud during start", async () => {
  const model_profile = { route_id: "local", session: {}, request: {} };
  params = { model_profile };
  voice = "reader";
  start.mockImplementationOnce(async () => {
    chosen = "openrouter";
    return Response.json({ ...started, voice });
  });
  const view = await panel();
  await view.click();
  expect(writes).toEqual([
    ["POST", "speech/say", { reading: "markdown", local_reading: { ...local_reading, voice, model_profile } }],
    ["DELETE", "speech/say/one", null],
  ]);
  expect(view.container.querySelector('[role="alert"]')).toBeTruthy();
});

it.each([{ engine: "google" }, { voice: "other" }, { local_reading: undefined }])("cancels an unconfirmed route %j before sending text", async mismatch => {
  start.mockResolvedValueOnce(Response.json({ ...started, ...mismatch }));
  const view = await panel();
  await view.click();
  expect(send).not.toHaveBeenCalled();
  expect(writes.at(-1)).toEqual(["DELETE", "speech/say/one", null]);
  expect(view.container.querySelector('[role="alert"]')).toBeTruthy();
});

it("closes only the failed session and shows the error", async () => {
  send.mockRejectedValueOnce(new Error("offline"));
  const view = await panel();
  await view.click();
  expect(writes.at(-1)).toEqual(["DELETE", "speech/say/one", null]);
  expect(view.container.querySelector('[role="alert"]')).toBeTruthy();
});
