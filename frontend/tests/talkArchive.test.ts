import "./support/initialLanguage";
import { act, createElement } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import TalkArchive from "../src/components/talk/TalkArchive";
import { LivePlayer } from "../src/lib/livePlayback";
import { PROJECTS_CHANGED } from "../src/lib/mcpBridge";
import { talkApi } from "../src/lib/talk";
import i18n from "../src/lib/i18n";
import { BASE } from "../src/lib/api";
import { mount } from "./support/mounted";

const cards = ["alpha", "beta"].map(pid => ({
  name: pid, pid, blocks: 2,
  live: { session: pid, created_at: 1, ended_at: 2, retention: "day", expires_at: 86402, busy: false, revision: pid },
}));
const history = (pid: string) => Response.json({ takes: [
  ...[1, 2].map(n => ({ pid, block: String(n), n, text: pid + " phrase", file: n + ".wav" })),
  { pid: "other", text: "foreign" },
] });
const failure = (error: string, status = 409) => Response.json({ error, detail: error }, { status });
const calls: { path: string; method: string; op?: string; kind?: string; lease?: string; revision?: string; retention?: string }[] = [];
const releases = () => calls.filter(c => c.op === "release").map(c => c.lease);
const pause = vi.fn();
let projects: typeof cards;
let intercept: (call: typeof calls[number]) => Response | Promise<Response> | undefined;

beforeEach(() => {
  projects = [...cards];
  calls.length = 0;
  pause.mockClear();
  intercept = () => undefined;
  vi.stubGlobal("Audio", class {
    pause = pause;
    play = async () => {};
  });
  vi.stubGlobal("fetch", async (input: string, init: RequestInit = {}) => {
    const url = input.slice(BASE.length);
    const call = { path: url, method: init.method ?? "GET", ...JSON.parse(String(init.body ?? "{}")) };
    calls.push(call);
    const reply = intercept(call);
    if (reply) return reply;
    if (url === "/projects?scope=live") return Response.json({ projects });
    if (url.endsWith("/policy")) return Response.json({ revision: "v1", retention: call.retention ?? "keep" });
    if (url.endsWith("/lease")) return Response.json(call.op === "acquire"
      ? { lease: "token" + calls.filter(c => c.op === "acquire").length } : { ok: true });
    if (url.startsWith("/history?pid=")) return history(url.split("=")[1]);
    throw new Error("Unexpected request " + url);
  });
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const panel = () => mount(createElement(TalkArchive));
const click = async (root: HTMLElement, text: string) => {
  const target = Array.from(root.querySelectorAll("button")).find(b => b.textContent?.includes(text));
  expect(target, root.textContent ?? "").toBeDefined();
  await act(async () => target!.click());
};
const t = i18n.t.bind(i18n);

it("distinguishes initial failure, retry and empty success independently of policy errors", async () => {
  let resolve!: (response: Response) => void;
  intercept = c => {
    if (c.path.endsWith("/policy")) return failure("policy_failed");
    if (c.path === "/projects?scope=live") return new Promise<Response>(done => { resolve = done; });
  };
  const { container } = await panel();
  const status = () => container.querySelector('[role="status"]')?.textContent;
  const alert = () => Array.from(container.querySelectorAll('[role="alert"]'))
    .find(message => !message.closest("details"))?.textContent;
  const reload = Array.from(container.querySelectorAll("button")).find(button => !button.closest("details"))!;
  expect(container.querySelector('details [role="alert"]')?.textContent).toContain("policy_failed");
  expect(alert()).toBeUndefined();
  expect(reload.textContent).toBe(t("talkArchive.reload"));
  expect(reload.tabIndex).toBe(0);
  reload.focus();
  expect(status()).toBe(t("r34archive.loading"));
  expect(container.textContent).not.toContain(t("talkArchive.empty"));
  await act(async () => resolve(failure("archive_failed")));
  expect(alert()).toBe(t("r34archive.failed", { detail: "archive_failed" }));
  expect(status()).toBeUndefined();
  expect(container.textContent).not.toContain(t("talkArchive.empty"));
  await act(async () => reload.click());
  expect(alert()).toBeUndefined();
  expect(status()).toBe(t("r34archive.loading"));
  await act(async () => resolve(Response.json({ projects: [] })));
  expect(status()).toBe(t("talkArchive.empty"));
  expect(alert()).toBeUndefined();
  expect(document.activeElement).toBe(reload);
  expect(container.querySelector('details [role="alert"]')?.textContent).toContain("policy_failed");
  expect(calls.map(c => c.path).sort()).toEqual([
    "/projects?scope=live", "/projects?scope=live", "/speech/live/archive/policy",
  ]);
});

it("keeps the focused conversation and preview on failed refresh until recovery removes it", async () => {
  const { container } = await panel();
  expect(calls.some(c => c.op === "acquire" || c.path.startsWith("/history"))).toBe(false);
  const card = container.querySelector<HTMLButtonElement>('button[aria-expanded="false"]')!;
  expect(card.textContent).toContain("alpha");
  await click(container, "alpha");
  await click(container, "alpha phrase");
  card.focus();
  intercept = c => c.path === "/projects?scope=live" ? failure("refresh_failed") : undefined;
  await act(async () => { window.dispatchEvent(new CustomEvent(PROJECTS_CHANGED)); });
  expect(container.querySelector('[role="alert"]')?.textContent).toBe(t("r34archive.stale", { detail: "refresh_failed" }));
  expect(document.activeElement).toBe(card);
  expect(card.getAttribute("aria-expanded")).toBe("true");
  expect(container.textContent).toContain("alpha phrase");
  expect(container.textContent).toContain("beta");
  expect(releases()).toEqual([]);
  expect(pause).not.toHaveBeenCalled();
  expect(Array.from(container.querySelectorAll("button")).filter(b => b.textContent === t("talkArchive.reload"))).toHaveLength(1);
  projects = [cards[1]];
  intercept = () => undefined;
  await click(container, t("talkArchive.reload"));
  expect(container.querySelector('[role="alert"]')).toBeNull();
  expect(container.textContent).not.toContain("alpha");
  expect(container.textContent).toContain("beta");
  expect(container.querySelector('button[aria-expanded="true"]')).toBeNull();
  expect(pause).toHaveBeenCalledOnce();
  expect(releases().sort()).toEqual(["token1", "token2"]);
  expect(calls.filter(c => c.path.startsWith("/history"))).toHaveLength(1);
});

it("announces pending takes, releases a failed reader and shows empty history only after success", async () => {
  const { container, unmount } = await panel();
  let resolve!: (response: Response) => void;
  intercept = c => c.path === "/history?pid=alpha" ? new Promise<Response>(done => { resolve = done; }) : undefined;
  const card = container.querySelector<HTMLButtonElement>('button[aria-expanded="false"]')!;
  card.focus();
  await act(async () => card.click());
  expect(card.parentElement?.querySelector('[role="status"]')?.textContent).toBe(t("r34archive.loadingTakes"));
  expect(container.textContent).not.toContain(t("history.empty"));
  expect(container.textContent).not.toContain(t("talkArchive.promote"));
  await act(async () => resolve(failure("history_failed")));
  expect(container.querySelector('[role="alert"]')?.textContent).toContain("history_failed");
  expect(container.querySelector('[role="status"]')).toBeNull();
  expect(card.getAttribute("aria-expanded")).toBe("false");
  expect(document.activeElement).toBe(card);
  expect(releases()).toEqual(["token1"]);
  await act(async () => card.click());
  await act(async () => resolve(Response.json({ takes: [] })));
  expect(container.querySelector('[role="alert"]')).toBeNull();
  expect(container.querySelector('[role="status"]')?.textContent).toBe(t("history.empty"));
  expect(container.textContent).not.toContain(t("talkArchive.empty"));
  expect(document.activeElement).toBe(card);
  await unmount();
  expect(releases()).toEqual(["token1", "token2"]);
  expect(calls.some(c => c.kind === "player")).toBe(false);
});

it("refreshes an empty archive and ignores stale reads without merging turns or deleting expired cards", async () => {
  projects = [];
  const { container, unmount } = await panel();
  expect(container.textContent).toContain(t("talkArchive.empty"));
  projects = [...cards];
  await act(async () => { window.dispatchEvent(new CustomEvent(PROJECTS_CHANGED)); });
  let resolve!: (r: Response) => void;
  intercept = c => c.path === "/history?pid=alpha" ? new Promise<Response>(done => { resolve = done; }) : undefined;
  await click(container, "alpha");
  await click(container, "beta");
  await act(async () => resolve(history("alpha")));
  expect(container.textContent).not.toMatch(/alpha phrase|foreign/);
  expect(container.textContent?.match(/beta phrase/g)).toHaveLength(2);
  await click(container, "beta phrase");
  await unmount();
  expect(pause).toHaveBeenCalledOnce();
  expect(releases().sort()).toEqual(["token1", "token2", "token3"]);
  expect(calls.some(c => c.method === "DELETE" || /listen|record/.test(c.path))).toBe(false);
});

it("requires a fresh revision and explicit save after a conflict", async () => {
  const { container } = await panel();
  const choose = async () => {
    const select = container.querySelector("select")!;
    await act(async () => {
      select.value = "none";
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
  };
  await choose();
  expect(calls.some(c => c.method === "PUT")).toBe(false);
  intercept = c => c.method === "PUT" ? failure("archive_policy_changed") : Response.json({ revision: "v2", retention: "week" });
  await click(container, t("talkArchive.save"));
  expect(container.textContent).toContain("archive_policy_changed");
  await click(container, t("talkArchive.reload"));
  expect(container.querySelector("select")?.value).toBe("week");
  intercept = () => undefined;
  await choose();
  await click(container, t("talkArchive.save"));
  expect(calls.at(-1)).toMatchObject({ method: "PUT", revision: "v2", retention: "none" });
});

it("releases only this window before promotion and retries busy responses", async () => {
  const first = await panel();
  const second = await panel();
  await click(first.container, "alpha");
  await click(second.container, "alpha");
  await click(first.container, "alpha phrase");
  intercept = c => c.path.endsWith("/promote") ? failure("say_archive_busy") : undefined;
  await click(first.container, t("talkArchive.promote"));
  expect(first.container.textContent).toContain("say_archive_busy");
  expect(releases().sort()).toEqual(["token1", "token3"]);
  expect(second.container.textContent).toContain("alpha phrase");
  await second.unmount();
  intercept = c => {
    if (!c.path.endsWith("/alpha/promote")) return;
    projects = [cards[1]];
    return Response.json({ pid: "alpha", promoted: true });
  };
  await click(first.container, "alpha");
  await click(first.container, t("talkArchive.promote"));
  expect(calls.filter(c => c.path.endsWith("/promote")).map(c => c.revision)).toEqual(["alpha", "alpha"]);
  expect(first.container.textContent).not.toContain("alpha");
  expect(calls.some(c => c.method === "DELETE")).toBe(false);
});

it("deletes manually and retries explicit restore after Finder Put Back", async () => {
  const { container, unmount } = await panel();
  intercept = c => {
    if (c.path === "/projects/alpha" && c.method === "DELETE") {
      projects = [cards[1]];
      return Response.json({ deleted: "alpha" });
    }
    if (c.path === "/projects/alpha/restore") return failure("restore_failed", 404);
  };
  await click(container, "alpha");
  await click(container, t("talkArchive.delete"));
  await click(container, t("undo.restore"));
  expect(container.textContent).toContain("Finder");
  intercept = c => {
    if (c.path !== "/projects/alpha/restore") return;
    projects = [...cards];
    return Response.json({ restored: "alpha" });
  };
  await click(container, t("undo.restore"));
  expect(container.textContent).not.toContain("Finder");
  await click(container, "alpha");
  expect(container.textContent).toContain("alpha phrase");
  await unmount();
});

function playback() {
  const nodes: { onended?: () => void; stop: () => void }[] = [];
  const ctx = {
    currentTime: 0, state: "running", close: async () => {},
    createAnalyser: () => ({ connect: (gain: unknown) => gain }),
    createGain: () => ({ gain: {}, connect() {} }),
    createBuffer: () => ({ duration: 1, copyToChannel() {} }),
    createBufferSource() {
      const node = { start() {}, stop: vi.fn(), connect() {} };
      nodes.push(node);
      return node;
    },
  };
  const player = new LivePlayer(null, () => ctx as unknown as AudioContext);
  player.handle({ kind: "hello", id: 1 });
  return { player, nodes };
}

const phrase = { project: "alpha", block: "a", aloud: true, player: 1, attempt: 1 };
const chunk = { ...phrase, kind: "chunk" as const, sr: 24000, data: "AAAAAA==" };
const end = { ...phrase, kind: "end" as const, ok: true, first_ms: null };

it("renews once per generation through SSE end until every node ends, not for other players", async () => {
  vi.useFakeTimers();
  const { player, nodes } = playback();
  player.handle({ ...chunk, player: 2 });
  player.handle({ ...chunk, aloud: false });
  player.handle({ ...phrase, kind: "start" });
  player.handle(chunk);
  player.handle(chunk);
  player.handle(end);
  expect(nodes).toHaveLength(2);
  nodes[1].onended!();
  await vi.advanceTimersByTimeAsync(5100);
  expect(calls.map(c => c.op)).toEqual(["acquire", "renew"]);
  nodes[0].onended!();
  await vi.advanceTimersByTimeAsync(5100);
  expect(releases()).toEqual(["token1"]);
  player.close();
});

it("releases a late acquisition after restart and never stops the replacement generation", async () => {
  let resolve!: (response: Response) => void;
  intercept = () => new Promise<Response>(done => { resolve = done; });
  const { player, nodes } = playback();
  player.handle(chunk);
  intercept = () => undefined;
  player.handle({ ...phrase, kind: "restart", attempt: 2 });
  player.handle({ ...chunk, attempt: 2 });
  nodes[0].onended!();
  resolve(Response.json({ lease: "late" }));
  await vi.waitFor(() => expect(releases()).toEqual(["late"]));
  expect(player.speaking).toBe(true);
  player.interrupt();
  player.close();
  await vi.waitFor(() => expect(releases()).toEqual(["late", "token2"]));
});

it("does not interrupt ordinary aloud audio on no_live_session", async () => {
  intercept = () => failure("no_live_session", 404);
  const { player, nodes } = playback();
  player.handle(chunk);
  player.handle(end);
  await act(async () => {});
  expect(player.speaking).toBe(true);
  nodes[0].onended!();
  player.close();
  expect(calls).toHaveLength(1);
});

it("holds independent session readers even for the same project", async () => {
  intercept = c => c.path === "/speech/say/alpha" ? Response.json({ session: "alpha", phrases: [] }) : undefined;
  await Promise.all([talkApi.session("alpha"), talkApi.session("alpha")]);
  expect(calls.filter(c => c.kind === "reader")).toHaveLength(2);
  expect(releases().sort()).toEqual(["token1", "token2"]);
});

it("retries denied reads and does not promote on unconfirmed release", async () => {
  const { container, unmount } = await panel();
  intercept = c => c.op === "acquire" ? failure("say_archive_busy") : undefined;
  await click(container, "alpha");
  expect(container.textContent).toContain("say_archive_busy");
  expect(calls.some(c => c.path.startsWith("/history"))).toBe(false);
  intercept = c => c.op === "release" ? failure("lost lease") : undefined;
  await click(container, "alpha");
  await click(container, t("talkArchive.promote"));
  expect(container.textContent).toContain("lost lease");
  expect(calls.some(c => c.path.endsWith("/promote"))).toBe(false);
  await unmount();
});

it("surfaces a renewal failure and releases once on server stop", async () => {
  vi.useFakeTimers();
  const errors = vi.fn();
  window.addEventListener("speech:aloud-error", errors, { once: true });
  intercept = c => c.op === "renew" ? failure("lease expired") : undefined;
  const { player, nodes } = playback();
  player.handle(chunk);
  await vi.advanceTimersByTimeAsync(5100);
  expect(errors).toHaveBeenCalledOnce();
  player.handle({ kind: "stop", project: phrase.project, aloud: true });
  nodes[0].onended!();
  player.close();
  await vi.advanceTimersByTimeAsync(5100);
  expect(releases()).toEqual(["token1"]);
});

it("retires a generation on an audio error or close before SSE end", async () => {
  const { player, nodes } = playback();
  player.handle(chunk);
  player.handle({ ...chunk, data: "!" });
  expect(nodes[0].stop).toHaveBeenCalledOnce();
  player.handle({ ...chunk, block: "b" });
  player.close();
  await vi.waitFor(() => expect(releases().sort()).toEqual(["token1", "token2"]));
});
