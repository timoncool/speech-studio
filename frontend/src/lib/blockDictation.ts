import { createContext, type RefObject } from "react";
import { ApiError, apiFetch, BASE, coded, postCoded } from "./api";
import { charOffset, spliceChars, type Block } from "./speech";
import { textareaSourceRange, textareaText } from "./textareaSource";
import packLanguages from "./tinyAsrPackLanguages.json";

export function captureSelection(pid: string, block: Block, area: HTMLTextAreaElement) {
  const [from, to] = textareaSourceRange(block.text, area.value, area.selectionStart, area.selectionEnd);
  return {
    pid, id: block.id, text: block.text, review: block.review, active: block.active, pinned: block.pinned,
    selectionStart: area.selectionStart, selectionEnd: area.selectionEnd,
    from: charOffset(block.text, from), to: charOffset(block.text, to),
    before: block.text.slice(0, from), selected: block.text.slice(from, to), after: block.text.slice(to),
  };
}

export type Target = ReturnType<typeof captureSelection> & {
  area: HTMLTextAreaElement;
  panel: RefObject<HTMLElement | null>;
  row: HTMLElement;
};

export const DictationTarget = createContext<((target: Target) => void) | null>(null);

export function sameSelection(target: Target) {
  return target.area.selectionStart === target.selectionStart && target.area.selectionEnd === target.selectionEnd;
}

export function matchesTarget(target: Target, pid: string, block: Block | undefined, committed: string | null = null) {
  return pid === target.pid && block?.id === target.id &&
    (block.text === target.text || block.text === committed) &&
    block.review !== "approved" && block.review === target.review &&
    block.active === target.active && block.pinned === target.pinned &&
    target.area.isConnected && target.row.contains(target.area) && !target.area.readOnly &&
    ((sameSelection(target) && target.area.value === textareaText(target.text)) ||
      (committed !== null && target.area.value === textareaText(committed)));
}

export function replaceSelection(target: Target, phrase: string) {
  return spliceChars(target.text, target.from, target.to, phrase);
}

const path = "/record/dictation";
export type DictationAnswer = { text: string; final: boolean; committed?: string; open?: string; tail?: string };
export type DictationDraft = DictationAnswer & { final: false };
export type TinyAsrPackFailure = { language: string; packages: string[] };

const languages = new Set(Object.values(packLanguages).flat());
export function tinyAsrLanguageCode(value: unknown) {
  return typeof value === "string" && (/^[a-z]{2,3}$/.test(value) || languages.has(value)) ? value : "";
}

export function tinyAsrPackFailure(error: unknown): TinyAsrPackFailure | null {
  if (!(error instanceof ApiError) || error.code !== "dictation_tinyasr_pack") return null;
  const language = tinyAsrLanguageCode(error.args.language);
  const packages = Array.isArray(error.args.packages)
    ? [...new Set(error.args.packages.filter((id): id is string => typeof id === "string" && Object.hasOwn(packLanguages, id)))] : [];
  return { language, packages };
}


/** One owner-only stream per active mic, independent of how long recognition takes.
 * The server sends one unsigned level byte per frame. Never play back a buffered backlog. */
async function followLevel(session: string, signal: AbortSignal, paint: (level: number) => void) {
  let stale: number | undefined;
  try {
    const response = await apiFetch(BASE + path, {
      method: "POST", headers: { "Content-Type": "application/json" }, signal, cache: "no-store",
      body: JSON.stringify({ op: "meter", session }),
    });
    if (!response.ok || !response.body || response.headers.get("content-type") !== "application/octet-stream") return;
    const reader = response.body.getReader();
    try {
      while (!signal.aborted) {
        const { value, done } = await reader.read();
        if (done || signal.aborted) break;
        if (!value?.length) continue;
        const level = value[value.length - 1] / 255;
        paint(level);
        window.clearTimeout(stale);
        if (level > 0) stale = window.setTimeout(() => paint(0), 240);
      }
    } finally {
      reader.releaseLock();
    }
  } catch {
    // Loss of visual feedback must never interrupt a phrase or insert a partial result.
  } finally {
    window.clearTimeout(stale);
    if (!signal.aborted) paint(0);
  }
}

export function recordPhrase(lang: string, names: string[], update: {
  recording: () => void;
  level?: (level: number) => void;
  finishing: () => void;
  cancelling: () => void;
  cancelled: () => void;
  answer: (answer: DictationAnswer) => void;
  failed: (error: unknown) => void;
}) {
  let session: string | undefined;
  let terminal: "finish" | "cancel" | undefined;
  const meter = new AbortController();
  const finishing = new AbortController();
  const cancelling = new AbortController();
  let cancelDeadline: number;
  let cancelTimedOut = false;
  let finished = false;
  let cleanup: { cause: unknown } | undefined;
  let interval = 1500;
  let timer: number;
  let limit: number;

  function cancelTimeout() {
    cancelTimedOut = true;
    // A delayed start still needs its own cancel once the server supplies a token.
    if (session) cancelling.abort();
    update.failed(new Error("cancel_timeout"));
  }

  async function close(op: "finish" | "cancel", token: string) {
    try {
      const response = await apiFetch(BASE + path, {
        signal: op === "finish" ? finishing.signal : cancelling.signal,
        method: "POST", keepalive: true, headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ op, session: token }),
      });
      if (op === "cancel") {
        if ((await coded<{ ok: boolean }>(response)).ok !== true) throw new Error("invalid_dictation");
        if (cancelTimedOut) return;
        if (cleanup) update.failed(cleanup.cause);
        else update.cancelled();
      } else {
        const answer = await coded<DictationAnswer>(response);
        if (finishing.signal.aborted) return;
        if (answer.final !== true || typeof answer.text !== "string") throw new Error("invalid_dictation");
        finished = true;
        update.answer(answer);
      }
    } catch (error) {
      if (op === "finish") {
        if (finishing.signal.aborted) return;
        cleanup = { cause: error };
        stop("cancel");
        return;
      } else if (cancelTimedOut) {
        return;
      } else if ((cleanup || finishing.signal.aborted) && error instanceof ApiError && error.code === "dictation_session") {
        // Failed recognition and completed finish both consume the server session.
        if (cleanup) update.failed(cleanup.cause);
        else update.cancelled();
        return;
      }
      update.failed(error);
    } finally {
      if (op === "cancel") window.clearTimeout(cancelDeadline);
    }
  }

  function stop(op: "finish" | "cancel") {
    if (finished || terminal === "cancel" || terminal === op) return;
    if (terminal === "finish") finishing.abort();
    terminal = op;
    meter.abort();
    if (op === "finish") update.finishing();
    else {
      update.cancelling();
      cancelDeadline = window.setTimeout(cancelTimeout, 16000);
    }
    window.clearTimeout(timer);
    window.clearTimeout(limit);
    if (session) void close(op, session);
  }

  async function draft() {
    // The 15 s idle lease starts on receipt, and a second draft cannot renew it during recognition.
    const started = performance.now();
    timer = window.setTimeout(() => stop("finish"), 12000);
    try {
      const answer = await postCoded<DictationAnswer>(path, { op: "draft", session });
      if (finished || terminal === "cancel") return;
      if (answer.final !== false || typeof answer.text !== "string") throw new Error("invalid_dictation");
      const segments = [answer.committed, answer.open, answer.tail];
      if (segments.some(part => part !== undefined && typeof part !== "string") ||
          (segments.some(part => part !== undefined) && segments.map(part => part ?? "").join("") !== answer.text)) {
        throw new Error("invalid_dictation");
      }
      update.answer(answer);
      if (!terminal) {
        window.clearTimeout(timer);
        const elapsed = performance.now() - started;
        if (elapsed >= 12000) stop("finish");
        else timer = window.setTimeout(draft, Math.max(0, interval - elapsed));
      }
    } catch (error) {
      if (terminal) return;
      cleanup = { cause: error };
      stop("cancel");
    }
  }

  void postCoded<{ session: string; stream?: boolean; meter?: boolean }>(path, { op: "start", lang, names }).then(result => {
    if (!result.session || typeof result.session !== "string") throw new Error("invalid_dictation");
    session = result.session;
    if (terminal) return close(terminal, session);
    if (result.stream !== undefined && typeof result.stream !== "boolean") {
      cleanup = { cause: new Error("invalid_dictation") };
      stop("cancel");
      return;
    }
    interval = result.stream ? 180 : 1500;
    update.recording();
    if (update.level && result.meter === true) void followLevel(session, meter.signal, update.level);
    timer = window.setTimeout(draft, interval);
    // Leave time for the final snapshot before the server's 90-second lease ends.
    limit = window.setTimeout(() => stop("finish"), 85000);
  }).catch(error => {
    finished = true;
    window.clearTimeout(cancelDeadline);
    if (!cancelTimedOut) update.failed(error);
  });
  return stop;
}
