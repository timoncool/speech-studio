/**
 * The studio as the window sees it, for the save/merge/recovery scenarios: an in-memory project store with the server's
 * save revisions and change notices, and a request gate that holds an answer until the test releases it.
 * Everything is a seam: the fake `fetch` below answers every request, the test decides when.
 */
import { WINDOW_ID } from "../../src/lib/api";
import { PROJECT_CHANGED } from "../../src/lib/mcpBridge";
import type { Block, Chapter } from "../../src/lib/speech";

export type StudioRequest = {
  method: "GET" | "PUT" | "POST" | "DELETE";
  path: string;
  pid: string | null;
  /** The revision the window's request names, when it names one. */
  base: number | undefined;
  window: string;
  body: unknown;
};

type Answer =
  | { send: true; mutate?: (project: Record<string, unknown>) => void }
  | { send: false; status: number; body: unknown }
  | { send: false; network: true; commit?: boolean; mutate?: (project: Record<string, unknown>) => void };

/** One request the test can answer by hand; every answer is applied to the store exactly as the server would. */
export type Exchange = {
  request: StudioRequest;
  respond: (mutate?: (project: Record<string, unknown>) => void) => void;
  refuse: (code: string, detail?: string) => void;
  fail: (status: number) => void;
  /** The connection drops: the request never reaches the studio, as a network failure. */
  failNetwork: () => void;
  /** The studio applies the request and its answer is lost: the state changed, the window only sees a network failure. */
  commitThenFail: (mutate?: (project: Record<string, unknown>) => void) => void;
};

type Matcher = { method?: StudioRequest["method"]; pid?: string; path?: string; window?: string };

type Stored = { project: Record<string, unknown>; kind: "speech" | "listen"; rev: number; last: string; other: number };

/** The server's `Saves`: only_authors_since refuses a save made on a state another author changed after it. */
function record(saves: Stored, actor: string): number {
  if (saves.last !== actor) {
    saves.other = saves.rev;
    saves.last = actor;
  }
  saves.rev += 1;
  return saves.rev;
}

function onlyBySince(saves: Stored, actor: string, base: number): boolean {
  const others = saves.last === actor ? saves.other : saves.rev;
  return base <= saves.rev && others <= base;
}

const json = (body: unknown, status = 200, rev?: number): Response =>
  new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json", ...(rev === undefined ? {} : { "x-project-rev": String(rev) }) },
  });

/** The text split modes of `POST /projects/{pid}/text`: one chapter of the new blocks, as the window installs it. */
function chaptersFrom(text: string, split: string): Chapter[] {
  if (!text.trim()) return [];
  const parts = split === "lines" ? text.split(/\r?\n/) : text.split(/\r?\n\s*\r?\n/);
  const blocks = parts
    .map((part) => part.split(/\s+/).filter(Boolean).join(" "))
    .filter(Boolean)
    .map((part, at): Block => ({ id: `new${at}`, speaker: "Narrator", voice: null, text: part, direction: "", pause_ms: null, hidden: false, takes: [], active: null, pinned: null, error: null, note: "", marker: "", start: null, end: null }));
  return [{ id: "nchapter", title: "", blocks }];
}

export class FakeStudio {
  private store = new Map<string, Stored>();
  private holds: Matcher[] = [];
  private waiting: Exchange[] = [];
  readonly requests: StudioRequest[] = [];

  install(pid: string, project: object, kind: "speech" | "listen" = "speech"): void {
    this.store.set(pid, { project: structuredClone(project) as Record<string, unknown>, kind, rev: 0, last: "", other: 0 });
  }

  /** The project as it now stands on disk. */
  project<T = Record<string, unknown>>(pid: string): T {
    const stored = this.store.get(pid);
    if (!stored) throw new Error(`no project ${pid}`);
    return structuredClone(stored.project) as T;
  }

  /** The revision the project is at. */
  rev(pid: string): number {
    return this.store.get(pid)?.rev ?? 0;
  }

  /** Holds the next request matching `where` until the test answers it. */
  hold(where: Matcher): void {
    this.holds.push(where);
  }

  /** The exchanges waiting for an answer, oldest first. */
  pending(where: Matcher = {}): Exchange[] {
    return this.waiting.filter((ex) => matches(ex.request, where));
  }

  /** The request that is waiting for an answer; fails the test when none matches. */
  next(where: Matcher): Exchange {
    const found = this.pending(where)[0];
    if (!found) throw new Error(`no held request ${JSON.stringify(where)}; requests: ${JSON.stringify(this.requests.map((r) => `${r.method} ${r.path}`))}`);
    return found;
  }

  /** Answers a held request when the test means to: use `respond`/`refuse` on the exchange. */
  get fetch(): typeof fetch {
    return this.handle as typeof fetch;
  }

  /** A background job of this window saves: the studio counts it as another author (the window's next save rebases). */
  jobSave(pid: string, mutate: (project: Record<string, unknown>) => void): number {
    return this.saveAs(pid, mutate, `job/window:${WINDOW_ID}`, `window:${WINDOW_ID}`, true);
  }

  /** Another window or an agent saves. */
  foreignSave(pid: string, mutate: (project: Record<string, unknown>) => void, by = "agent"): number {
    return this.saveAs(pid, mutate, by, by, false);
  }

  private saveAs(pid: string, mutate: (project: Record<string, unknown>) => void, author: string, by: string, job: boolean): number {
    const stored = this.store.get(pid);
    if (!stored) throw new Error(`no project ${pid}`);
    mutate(stored.project);
    const rev = record(stored, author);
    announce(pid, rev, by, job);
    return rev;
  }

  private takeHold(request: StudioRequest): boolean {
    const at = this.holds.findIndex((where) => matches(request, where));
    if (at < 0) return false;
    this.holds.splice(at, 1);
    return true;
  }

  private answer(request: StudioRequest, answer: Answer): Response {
    const stored = request.pid === null ? undefined : this.store.get(request.pid);
    if (answer.send === false && "network" in answer) {
      if (answer.commit) this.answer(request, { send: true, mutate: answer.mutate });
      throw new TypeError("Failed to fetch");
    }
    if (answer.send === false) {
      const body = answer.body as { error?: string } | null;
      return json(answer.status === 409 ? { error: "project_changed", detail: body?.error ?? "conflict" } : body ?? { error: "refused" }, answer.status);
    }
    if (!stored) return json({ error: "no_project" }, 404);
    answer.mutate?.(stored.project);
    const route = request.path;
    if (request.method === "GET") return json(stored.project, 200, stored.rev);
    if (request.method === "PUT") {
      const actor = request.window ? `window:${request.window}` : "studio";
      if (request.base !== undefined && !onlyBySince(stored, actor, request.base)) {
        return json({ error: "project_changed", detail: `the project is at revision ${stored.rev}` }, 409);
      }
      if (stored.kind === "listen") {
        const body = request.body as { recognition?: number };
        const was = stored.project.recognition as number | undefined;
        if ((body.recognition ?? 0) !== (was ?? 0)) {
          return json({ error: "project_changed", detail: "the recording was recognised again" }, 409);
        }
      }
      const status = stored.project.status;
      stored.project = { ...(request.body as Record<string, unknown>) };
      if (stored.kind === "speech" && status !== undefined) stored.project.status = status;
      const rev = record(stored, actor);
      announce(request.pid!, rev, actor, false);
      return json(stored.project, 200, rev);
    }
    if (request.method === "POST" && route.endsWith("/text")) {
      const body = request.body as { text: string; split?: string };
      stored.project.chapters = chaptersFrom(body.text ?? "", body.split ?? "paragraphs");
      const actor = request.window ? `window:${request.window}` : "studio";
      const rev = record(stored, actor);
      announce(request.pid!, rev, actor, false);
      return json(stored.project, 200, rev);
    }
    if (request.method === "POST") return json({ job_id: "job1" }, 200, stored.rev);
    return json({ error: "bad_request" }, 400);
  }

  private handle = async (input: string | URL | Request, init: RequestInit = {}): Promise<Response> => {
    const raw = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
    const path = new URL(raw, "http://studio.test").pathname;
    const method = (init.method ?? "GET").toUpperCase() as StudioRequest["method"];
    const headers = new Headers(init.headers);
    const pid = /^\/(?:projects|listen)\/([A-Za-z0-9]+)/.exec(path)?.[1] ?? null;
    const baseHeader = headers.get("x-project-rev");
    const request: StudioRequest = {
      method,
      path,
      pid,
      base: baseHeader === null ? undefined : Number(baseHeader),
      window: headers.get("x-speech-window") ?? "",
      body: typeof init.body === "string" ? JSON.parse(init.body) : init.body,
    };
    // the window tells the studio its interface language as soon as the page loads
    if (path.startsWith("/settings/") || raw.includes("/settings/")) return json({});
    this.requests.push(request);
    if (!this.takeHold(request)) return this.answer(request, { send: true });
    const answer = await new Promise<Answer>((resolve) => {
      this.waiting.push({
        request,
        respond: (mutate) => resolve({ send: true, mutate }),
        refuse: (code, detail) => resolve({ send: false, status: 409, body: { error: code, detail } }),
        failNetwork: () => resolve({ send: false, network: true }),
        commitThenFail: (mutate) => resolve({ send: false, network: true, commit: true, mutate }),
        fail: (status) => resolve({ send: false, status, body: { error: "http_failure" } }),
      });
    });
    this.waiting = this.waiting.filter((ex) => ex.request !== request);
    return this.answer(request, answer);
  };
}

function matches(request: StudioRequest, where: Matcher): boolean {
  return (
    (where.method === undefined || request.method === where.method) &&
    (where.pid === undefined || request.pid === where.pid) &&
    (where.path === undefined || request.path === where.path) &&
    (where.window === undefined || request.window === where.window)
  );
}

function announce(pid: string, rev: number, by: string, job: boolean): void {
  window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "project", pid, rev, by, job } }));
}
