import { act, createElement } from "react";
import { afterAll, beforeAll, beforeEach, expect, it, vi } from "vitest";
import BridgeHost from "../src/components/BridgeHost";
import { usePublishEditor } from "../src/lib/editorBridge";
import { AGENT_ACTION, readPage, startBridge } from "../src/lib/mcpBridge";
import { useActingSession } from "../src/lib/performance/session";
import { connectPerformance } from "../src/lib/performance/transport";
import * as person from "../src/lib/person";
import { block, project, take } from "./support/factories";
import { mount } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key } }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }) }));

const lang = { selected: "ru", effective: "ru", source: "block" } as const;
const book = project([block("b", "original", [take(1)]), block("other", "other")], {
  reading_revisions: { "b@1": "original", "r@1": "private-reading" },
  performance: { schema: 1, bindings: [{ schema: 1, blockId: "b", mode: "inherit",
    reading: { original: { id: "b", rev: 1, digest: "one" }, selected: { id: "r", rev: 1, digest: "two" },
      approved: true, requiresTranslation: false, preparedDigest: "three" },
    languagePlan: { sourceLang: lang, textLang: lang, speechLang: lang, segments: [],
      profile: { id: "p", version: "1", rules: [], segmenter: "s", alignmentUnit: "a", metricUnit: "m", pronunciation: [] } },
  }] },
});
let stream = 8;
let current = true;
let selected = ["b"];
const installed = { project: book, revision: 7, current: () => current, sending: () => false };
const forbidden = vi.fn(async () => { throw Error("unexpected author operation"); });
const post = vi.fn(async () => new Response(null, { status: 204 }));
const actions = vi.fn();
let send: (event: { data: string }) => Promise<void>;
let target: object;
let delay: Promise<void> | undefined;
const operations: string[] = [];
const originalError = console.error;
const originalWarn = console.warn;

function Editor() {
  useActingSession("book", installed);
  usePublishEditor({ kind: "speech", pid: "book", state: () => ({ selected }), select: () => false,
    player: { state: () => ({}), play: forbidden, pause: forbidden, seek: forbidden, set: forbidden } });
  return createElement(BridgeHost);
}

beforeAll(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("EventSource", class {
    set onmessage(handler: typeof send) { send = handler; }
  });
  vi.stubGlobal("fetch", post);
  vi.stubGlobal("Audio", forbidden);
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 0, 10, 10));
  window.addEventListener(AGENT_ACTION, actions);
  startBridge();
  await send({ data: JSON.stringify({ window: 8 }) });
  connectPerformance({
    open: async () => ({ pid: "book", rev: 7, ttl_seconds: 600, capture: true, m1: true, m2: false,
      batchEnabled: true, roles: ["role"], blocks: [{ id: "b", role_id: "role" }, { id: "other", role_id: null }] }),
    close: async () => {}, capture: forbidden, batch: forbidden, line: forbidden, audition: forbidden,
    unlink: forbidden, previewReading: forbidden, commitReading: forbidden,
    async stylePlan(pid, editor, body) {
      if (!("proposal" in body)) return forbidden();
      expect(pid).toBe("book");
      expect(editor).toBeTruthy();
      expect(body.window).toBe(stream);
      expect(body.expected_revision).toBe(7);
      const message = body.proposal;
      operations.push(Object.keys(message)[0]);
      if ("bind" in message) {
        expect(message.bind).toEqual({ style_blocks: ["b"], prosody_blocks: ["b"], reading_blocks: ["b"], batch: true });
        return { rev: 7, bound: true };
      }
      await delay;
      return { rev: 7, status: "deliver" in message ? "delivered" : "reject" in message ? "rejected" : "opened", target };
    },
  }, () => true);
});

beforeEach(() => {
  current = true;
  selected = ["b"];
  target = { mode: "reading", bid: "b" };
  delay = undefined;
  operations.length = 0;
  post.mockClear();
  return () => {
    expect(forbidden).not.toHaveBeenCalled();
    expect(actions).not.toHaveBeenCalled();
    expect(post).not.toHaveBeenCalled();
  };
});

afterAll(() => {
  window.removeEventListener(AGENT_ACTION, actions);
  console.error = originalError;
  console.warn = originalWarn;
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function notice(proposal_id: string, withdrawn = false, window = 8) {
  return send({ data: JSON.stringify({ id: "p1", window, command: "performance_review", args: { proposal_id, withdrawn } }) });
}

async function click(key: string) {
  const control = Array.from(document.querySelectorAll("button")).find(button => button.textContent === key)!;
  expect(control.hasAttribute("data-person-only")).toBe(true);
  vi.spyOn(person, "byPerson").mockReturnValueOnce(true);
  await act(async () => control.click());
}

it("keeps delivery private, ignores another window, coalesces duplicates and opens only the requested reading", async () => {
  const { container } = await mount(createElement(Editor));
  const id = crypto.randomUUID();
  await act(async () => notice(id, false, 9));
  expect(operations).toEqual(["bind"]);
  await act(async () => { await Promise.all([notice(id), notice(id)]); });
  expect(container.querySelectorAll('[role="dialog"]')).toHaveLength(1);
  expect(readPage()).toBe("");
  await act(async () => container.querySelector("button")!.click());
  expect(operations).toEqual(["bind", "deliver"]);
  await click("fk049window.open");
  expect(operations).toEqual(["bind", "deliver", "open"]);
  expect(Array.from(container.querySelectorAll("textarea"), field => field.value)).toEqual(["original", "private-reading"]);
  expect(readPage()).toBe("");
  expect(container.querySelector(":checked")).toBeNull();
});

it("does not resurrect a withdrawal before or during delivery, or a rejected proposal", async () => {
  const { container } = await mount(createElement(Editor));
  const first = crypto.randomUUID();
  const second = crypto.randomUUID();
  let release!: () => void;
  delay = new Promise(resolve => { release = resolve; });
  await act(async () => {
    await notice(first, true);
    await notice(first);
    const pending = notice(second);
    await Promise.resolve();
    await notice(second, true);
    release();
    await pending;
    await notice(second);
  });
  expect(container.textContent).toBe("");
  expect(operations).toEqual(["bind", "deliver"]);
  const id = crypto.randomUUID();
  await act(async () => notice(id));
  await click("fk049window.reject");
  await act(async () => notice(id));
  expect(operations).toEqual(["bind", "deliver", "deliver", "reject"]);
  expect(container.textContent).toBe("");
});

it("removes a pending card when the window changes and refuses a stale click", async () => {
  const { container } = await mount(createElement(Editor));
  await act(async () => notice(crypto.randomUUID()));
  const focus = vi.spyOn(document, "hasFocus").mockReturnValue(false);
  try {
    for (stream of [9, 8]) {
      await act(async () => send({ data: JSON.stringify({ window: stream }) }));
      expect(container.textContent).toBe("");
    }
  } finally {
    focus.mockRestore();
  }
  await act(async () => notice(crypto.randomUUID()));
  current = false;
  await click("fk049window.open");
  expect(container.textContent).toBe("");
  expect(operations).toEqual(["bind", "deliver", "bind", "bind", "deliver"]);
});

it("rejects an unbound target or an operation smuggled into a delivery", async () => {
  const { container } = await mount(createElement(Editor));
  const error = vi.spyOn(console, "error").mockImplementation(() => {});
  try {
    for (target of [{ mode: "reading", bid: "other" }, { mode: "reading", bid: "b", accept: true },
      { mode: "batch", chapter: "wrong", selected_ids: ["b"] }, { mode: "line_private", bid: "b" }]) {
      await act(async () => notice(crypto.randomUUID()));
      expect(container.textContent).toBe("");
    }
    expect(error.mock.calls).toEqual(Array(4).fill(["proposal_delivery_failed"]));
  } finally {
    error.mockRestore();
  }
});

it.each(["block", "revision", "withdraw"])("does not open after a concurrent change: %s", async change => {
  const { container } = await mount(createElement(Editor));
  const id = crypto.randomUUID();
  await act(async () => notice(id));
  let release!: () => void;
  delay = new Promise(resolve => { release = resolve; });
  await click("fk049window.open");
  expect(operations).toEqual(["bind", "deliver", "open"]);
  if (change === "block") selected = ["other"];
  if (change === "revision") current = false;
  await act(async () => {
    if (change === "withdraw") await notice(id, true);
    release();
  });
  expect(container.textContent).toBe("");
});

it.each(["style", "role"])("shows the %s binding without fetching a catalog or starting an audition", async mode => {
  target = { mode, bid: "b" };
  const { container } = await mount(createElement(Editor));
  await act(async () => notice(crypto.randomUUID()));
  await click("fk049window.open");
  expect(container.textContent).toContain(mode === "role" ? "role · manner.base" : "role · b");
  expect(container.textContent).toContain("manner.title");
  expect(operations).toEqual(["bind", "deliver", "open"]);
  expect(readPage()).toBe("");
});

it.each(["prosody", "batch"])("opens %s without a decision, media or render", async mode => {
  target = mode === "batch" ? { mode, chapter: "c", selected_ids: ["b"] } : { mode, bid: "b" };
  const { container } = await mount(createElement(Editor));
  await act(async () => notice(crypto.randomUUID()));
  await click("fk049window.open");
  expect(container.textContent).toContain(mode === "batch" ? "fk043.title" : "directorCompareUi.blindComparison");
  expect(container.querySelector("audio, :checked, [aria-pressed=true]")).toBeNull();
  expect(operations).toEqual(["bind", "deliver", "open"]);
  expect(readPage()).toBe("");
});
