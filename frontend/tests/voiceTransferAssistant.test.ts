// @vitest-environment happy-dom
import { act, createElement } from "react";
import { afterEach, expect, it, vi } from "vitest";
import type { VoiceEntry } from "../src/lib/api";
import { mount } from "./support/mounted";

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function setup() {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  let provider = "server";
  let count = 0;
  const confirm = vi.fn(async () => Response.json({ draft: "Hello, world!" }));
  const cancel = vi.fn(async () => Response.json({ cancelled: true }));
  const request = vi.fn(async (url: string, init?: RequestInit) => {
    const path = new URL(url, location.href).pathname;
    if (path === "/settings/ui-lang") return Response.json({});
    if (path === "/engine/capabilities") return Response.json({ llm_provider: provider });
    if (path !== "/voices/transfer/suggest") throw new Error(path);
    const body = JSON.parse(String(init?.body));
    if (body.action === "prepare") return Response.json({
      token: String(++count), recipient: { provider, address: "https://test.invalid", model: "example" },
    });
    if (body.action === "confirm") return confirm();
    if (body.action === "cancel") return cancel();
    throw new Error(body.action);
  });
  vi.stubGlobal("fetch", request);
  const { default: VoiceTransfer } = await import("../src/components/voices/VoiceTransfer");
  const { default: i18n } = await import("../src/lib/i18n");
  const { SELECTION_CHANGED } = await import("../src/lib/api");
  const onKept = vi.fn();
  const screen = (name: string) => createElement(VoiceTransfer, {
    source: { name, audio: "private.wav", card: { lang: "zh" } } as VoiceEntry, onClose: vi.fn(), onKept,
  });
  request.mockClear();
  const view = await mount(screen("Private"));
  const { container } = view;
  const button = (key: string) => [...container.querySelectorAll("button")].find(b => b.textContent === (i18n.t as unknown as (k: string) => string)(key));
  const click = async (key: string) => {
    expect(button(key)?.disabled).toBe(false);
    await act(async () => button(key)!.click());
  };
  const edit = async (value: string) => {
    const area = container.querySelector("textarea")!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(area, value);
      area.dispatchEvent(new Event("input", { bubbles: true }));
    });
  };
  await edit("Hello world");
  return {
    ...view, edit, button, click, request, confirm, cancel, onKept,
    preview: () => click("transferHelp.preview"), send: () => click("transferHelp.send"),
    change: () => view.rerender(screen("New")),
    switchProvider: () => { provider = "openrouter"; },
    notify: () => act(async () => { window.dispatchEvent(new Event(SELECTION_CHANGED)); }),
  };
}

it("edits offline, previews the exact payload and sends once without accepting or saving", async () => {
  const ui = await setup();
  expect(ui.request).not.toHaveBeenCalled();
  await ui.preview();
  expect(ui.container.textContent).toContain("Hello world");
  expect(ui.container.textContent).toContain("https://test.invalid");
  expect(ui.container.textContent).toContain("example");
  expect(ui.confirm).not.toHaveBeenCalled();
  await ui.send();
  expect(ui.confirm).toHaveBeenCalledTimes(1);
  const posts = ui.request.mock.calls.filter(([, init]) => init?.method === "POST");
  const input = { provider: "server", text: "Hello world", operation: "punctuate" };
  expect(posts.map(([, init]) => JSON.parse(String(init?.body)))).toEqual([
    { action: "prepare", input }, { action: "confirm", input, token: "1" },
  ]);
  for (const [, init] of posts) {
    expect(init?.redirect).toBe("error");
    expect(new Headers(init?.headers).get("x-speech-window")).toBeTruthy();
  }
  const area = ui.container.querySelector("textarea")!;
  expect(area.value).toBe("Hello world");
  const total = ui.request.mock.calls.length;
  await ui.click("transferHelp.accept");
  expect(area.value).toBe("Hello, world!");
  expect(ui.request).toHaveBeenCalledTimes(total);
  expect(ui.onKept).not.toHaveBeenCalled();
});

it("revokes approval before sending on profile changes, even without a notification", async () => {
  const ui = await setup();
  await ui.preview();
  await ui.notify();
  expect(ui.button("transferHelp.send")).toBeUndefined();
  await ui.preview();
  ui.switchProvider();
  await ui.send();
  expect(ui.confirm).not.toHaveBeenCalled();
  expect(ui.cancel).toHaveBeenCalledTimes(2);
  expect(ui.container.querySelector('[role="alert"]')).toBeTruthy();
});

it("cancels during body reading even if revocation fails and ignores the late body", async () => {
  const ui = await setup();
  let finish!: (value: unknown) => void;
  const response = Response.json({});
  vi.spyOn(response, "json").mockImplementation(() => new Promise(resolve => { finish = resolve; }));
  ui.confirm.mockResolvedValueOnce(response);
  ui.cancel.mockRejectedValueOnce(new TypeError());
  await ui.preview();
  await ui.send();
  const signal = ui.request.mock.calls.at(-1)![1]!.signal!;
  await ui.click("jobs.cancel");
  expect(signal.aborted).toBe(true);
  expect(ui.container.querySelector('[role="alert"]')).toBeTruthy();
  await ui.preview();
  await act(async () => finish({ draft: "stale" }));
  expect(ui.container.textContent).not.toContain("stale");
  await ui.send();
  expect(ui.button("transferHelp.accept")).toBeTruthy();
  await ui.edit("Changed");
  expect(ui.button("transferHelp.accept")).toBeUndefined();
});

it("requires fresh review after rejection and drops the answer on a source change", async () => {
  const ui = await setup();
  ui.confirm.mockResolvedValueOnce(Response.json({ error: "provider_rejected" }, { status: 502 }));
  await ui.preview();
  await ui.send();
  expect(ui.container.textContent).toContain("provider_rejected");
  expect(ui.button("transferHelp.send")).toBeUndefined();
  expect(ui.confirm).toHaveBeenCalledTimes(1);
  await ui.preview();
  await ui.send();
  expect(ui.button("transferHelp.accept")).toBeTruthy();
  await ui.change();
  expect(ui.button("transferHelp.accept")).toBeUndefined();
});

it("reviews translation with the target language and duration and revokes it on close", async () => {
  const ui = await setup();
  await ui.preview();
  const mode = ui.container.querySelectorAll("select")[1];
  await act(async () => {
    mode.value = "translate";
    mode.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(ui.button("transferHelp.send")).toBeUndefined();
  const seconds = ui.container.querySelector('input[type="number"]')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(seconds, "2.5");
    seconds.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await ui.preview();
  expect(JSON.parse(String(ui.request.mock.calls.at(-1)![1]!.body)).input.operation)
    .toEqual({ translate: { lang: "en", duration_s: 2.5 } });
  await ui.unmount();
  expect(ui.cancel).toHaveBeenCalledTimes(2);
  expect(ui.confirm).not.toHaveBeenCalled();
});
