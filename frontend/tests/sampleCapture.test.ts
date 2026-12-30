// @vitest-environment happy-dom
import "./support/initialLanguage";
import { act, createElement } from "react";
import { expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import { block, project, take } from "./support/factories";
import { ActingContext, type ActingScope } from "../src/lib/performance/editor";
import { currentWindow, ownerFor } from "../src/lib/performance/transport";
import { useActingSession } from "../src/lib/performance/session";
import { connectActing } from "../src/acting-editor";
import { useStore } from "../src/store";
import BlockRow, { type BlockActions } from "../src/components/speech/BlockRow";

vi.mock("../src/lib/person", async original => ({
  ...await original<typeof import("../src/lib/person")>(), byPerson: () => true,
}));
vi.mock("../src/lib/engines", async original => ({
  ...await original<typeof import("../src/lib/engines")>(), useEngines: () => null,
}));
vi.mock("../src/components/voices/RefTrim", () => ({ default: () => null }));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));
vi.mock("../src/components/speech/EngineSelect", () => ({ default: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const click = (el: HTMLElement) => act(async () => { el.click(); });
const ipc = { open: vi.fn(), close: vi.fn(), unlink: vi.fn(), capture: vi.fn() };
useStore.setState({ stage: "ready", mode: "speech" });
connectActing({ ...ipc, read: vi.fn(), save: vi.fn() });

it("installs a stable capture grant only for the discovered editor and revokes it on departure", async () => {
  const installed = { project: project([block("a", "one")]), revision: 4, current: () => true, sending: () => false };
  ipc.open.mockResolvedValue({ pid: "p", rev: 4, ttl_seconds: 600, capture: true, m1: true, m2: false,
    roles: [], blocks: [{ id: "a", role_id: null }] });
  let scope: ActingScope | undefined;
  function Editor() {
    scope = useActingSession("p", installed)?.context.scopes.get("a");
    return null;
  }
  const view = await mount(createElement(Editor));
  const driver = scope?.capture;
  expect(driver).toBeDefined();
  await view.rerender(createElement(Editor));
  expect(scope?.capture).toBe(driver);
  expect(ipc.capture).not.toHaveBeenCalled();
  await view.unmount();
  await expect(driver!.start({ purpose: "style", storage: "session", lang: "en" }, new AbortController().signal))
    .rejects.toThrow("acting_forbidden");
});
async function panel(allowed = true) {
  const ticket = crypto.randomUUID();
  const capture = vi.fn(async (_pid: string, _editor: string, _revision: number, op: string, body: Record<string, unknown>) => {
    switch (op) {
      case "start": return { ticket };
      case "stop": return { frames: 8, sample_rate: 24000 };
      case "confirm": return { sample_id: ticket, storage: body.storage };
      case "cancel": return { cancelled: true };
      default: throw Error(op);
    }
  });
  ipc.capture.mockImplementation(capture);
  ipc.open.mockResolvedValue({ pid: "p", rev: 4, capture: allowed, blocks: [{ id: "a", role_id: null }] });
  const owner = ownerFor("p", currentWindow()!);
  await owner.open(4);
  const row = block("a", "one", [take(1)]);
  const scope: ActingScope = { role: null, source: "inherit", linkedTakes: [], actions: [] };
  scope.capture = owner.capture("a", null, 4, row.text, undefined, () => true);
  const context = { pid: "p", revision: 4, scopes: new Map([["a", scope]]) };
  const ui = (pid: string) => createElement(ActingContext.Provider, { value: context }, createElement(BlockRow, {
    pid, block: row, index: 0, engine: "test", projectEngine: "test", projectLang: "en", speakerEngine: null,
    voice: null, selected: false, selecting: false, open: true, side: null, stressing: false, doubts: [],
    state: "ready", rendering: false, playing: false, playingTake: null, simple: false, inheritedParams: {} as never,
    variants: null, tint: "", a: { focus: vi.fn(), release: vi.fn() } as unknown as BlockActions,
  }));
  const view = await mount(ui("p"));
  const control = (name: string) => document.querySelector<HTMLButtonElement>(`[data-sample="${name}"]`)!;
  const opener = view.container.querySelector<HTMLButtonElement>("[data-sample=open]")!;
  return { ...view, ui, capture, ticket, control, opener, owner, scope };
}

it("opens without capture and requires consent", async () => {
  const { opener, capture, control } = await panel();
  expect(opener).not.toBeNull();
  await click(opener);
  expect(control("start").disabled).toBe(true);
  expect(capture).not.toHaveBeenCalled();
});

type Panel = Awaited<ReturnType<typeof panel>>;
async function start(view: Panel) {
  await click(view.opener);
  await click(view.control("permission"));
  await click(view.control("start"));
}

async function change(element: HTMLElement, value: string) {
  await act(async () => {
    const select = element instanceof HTMLSelectElement;
    const prototype = select ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(prototype, "value")!.set!.call(element, value);
    element.dispatchEvent(new Event(select ? "change" : "input", { bubbles: true }));
  });
}

it("denies capture without a grant", async () => {
  const view = await panel(false);
  expect(view.opener).toBeNull();
  expect(view.capture).not.toHaveBeenCalled();
});

it("binds consent to target and saves the last frame once", async () => {
  const { opener, control, capture, ticket, unmount } = await panel();
  await click(opener);
  await click(control("permission"));
  await change(control("purpose"), "line");
  expect(control("start").disabled).toBe(true);
  await click(control("permission"));
  await change(control("storage"), "project");
  expect(control("start").disabled).toBe(true);
  expect(capture).not.toHaveBeenCalled();
  await click(control("permission"));
  await act(async () => {
    const button = control("start");
    button.click();
    button.click();
    await new Promise(resolve => setTimeout(resolve, 20));
  });
  expect(capture).toHaveBeenCalledTimes(1);
  expect(capture).toHaveBeenCalledWith("p", expect.any(String), 4, "start", {
    block_id: "a", role_id: null, purpose: "line", sample_lang: "en", storage: "project",
    reading: { id: "a", rev: 1, digest: expect.stringMatching(/^[a-f0-9]{64}$/) }, request_id: expect.any(String),
  });
  await click(control("stop"));
  await click(control("confirm"));
  for (const invalid of ["8", "9", "-1", "1.5", ""]) {
    await change(control("from"), invalid);
    expect(control("confirm").disabled).toBe(true);
  }
  await change(control("from"), "7");
  expect(control("save").disabled).toBe(true);
  await change(control("to"), "9");
  expect(control("confirm").disabled).toBe(true);
  await change(control("to"), "8");
  await click(control("confirm"));
  await click(control("save"));
  expect(document.body.innerHTML).not.toContain(ticket);
  await unmount();
  expect(capture.mock.calls.map(call => call[3])).toEqual(["start", "stop", "confirm"]);
  expect(capture.mock.calls[2][4]).toEqual({ ticket, from: 7, to: 8, request_id: expect.any(String),
    purpose: "line", storage: "project", consent: true });
});

it.each(["acting_forbidden", "acting_busy", "acting_unavailable"])("requires new permission after %s", async code => {
  const view = await panel();
  view.capture.mockRejectedValueOnce(code);
  await start(view);
  expect(document.querySelector("[role=dialog] [role=alert]")).not.toBeNull();
  expect(view.control("start").disabled).toBe(true);
  await click(view.control("permission"));
  await click(view.control("start"));
  expect(view.control("stop")).not.toBeNull();
  await view.unmount();
  expect(view.capture.mock.calls.map(call => call[3])).toEqual(["start", "start", "cancel"]);
});

it.each(["start", "stop", "confirm"])("releases only the old owner during %s", async phase => {
  const view = await panel();
  type CaptureResult = Awaited<ReturnType<typeof view.capture>>;
  let resolveCapture!: (result: CaptureResult) => void;
  const pending = new Promise<CaptureResult>(resolve => { resolveCapture = resolve; });
  if (phase === "start") view.capture.mockReturnValueOnce(pending);
  await start(view);
  if (phase === "stop") view.capture.mockReturnValueOnce(pending);
  if (phase !== "start") await click(view.control("stop"));
  if (phase === "confirm") {
    view.capture.mockReturnValueOnce(pending);
    await click(view.control("confirm"));
    await click(view.control("save"));
  }
  await view.rerender(view.ui("other"));
  const second = await panel();
  await start(second);
  await act(async () => {
    resolveCapture(phase === "start" ? { ticket: view.ticket } : phase === "stop"
      ? { frames: 8, sample_rate: 24000 } : { sample_id: view.ticket, storage: "session" });
  });
  const cancels = [...view.capture.mock.calls, ...second.capture.mock.calls].filter(call => call[3] === "cancel");
  expect(cancels).toEqual([["p", view.capture.mock.calls[0][1], 4, "cancel", {
    ticket: view.ticket, request_id: expect.any(String),
  }]]);
  expect(second.control("stop")).not.toBeNull();
});

it("opens only a confirmed line and never exposes the ticket after owner loss", async () => {
  const view = await panel();
  const driver = view.scope.capture!;
  expect(driver.lineEnabled).toBe(false);
  await expect(driver.openLine()).rejects.toThrow("acting_forbidden");
  const recording = await driver.start({ purpose: "line", storage: "session", lang: "en" }, new AbortController().signal);
  await recording.stop();
  await expect(recording.saveSample(7, 8, false)).rejects.toThrow("bad_request");
  expect(driver.lineEnabled).toBe(false);
  await recording.saveSample(7, 8, true);
  expect(driver.lineEnabled).toBe(true);
  expect(await driver.openLine()).toMatchObject({ sample_id: view.ticket, storage: "session", from: 7, to: 8,
    reading: { id: "a", rev: 1 } });
  view.owner.close();
  expect(driver.lineEnabled).toBe(false);
  await expect(driver.openLine()).rejects.toThrow("acting_forbidden");
  expect(view.capture.mock.calls.map(call => call[3])).toEqual(["start", "stop", "confirm"]);
});

it("rejects stale selected text before acquiring the device", async () => {
  const view = await panel();
  const digest = Array.from(new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode("one"))),
    value => value.toString(16).padStart(2, "0")).join("");
  const original = { id: "a", rev: 1, digest };
  const driver = view.owner.capture("a", null, 4, "one", {
    original, selected: original, approved: true, preparedDigest: digest, requiresTranslation: false,
  }, () => true, "other")!;
  await expect(driver.start({ purpose: "line", storage: "session", lang: "en" }, new AbortController().signal))
    .rejects.toThrow("acting_forbidden");
  expect(view.capture).not.toHaveBeenCalled();
});

it("Escape cancels once and restores focus", async () => {
  const view = await panel();
  await act(async () => { view.opener.focus(); });
  await start(view);
  await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
  expect(document.activeElement).toBe(view.opener);
  await view.unmount();
  expect(view.capture.mock.calls.map(call => call[3])).toEqual(["start", "cancel"]);
});
