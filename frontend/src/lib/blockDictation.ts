import { createContext, type RefObject } from "react";
import { ApiError, apiFetch, BASE, coded, postCoded } from "./api";
import { charOffset, spliceChars, type Block } from "./speech";
import { textareaSourceRange, textareaText } from "./textareaSource";

export function captureSelection(pid: string, block: Block, area: HTMLTextAreaElement) {
  const [from, to] = textareaSourceRange(block.text, area.value, area.selectionStart, area.selectionEnd);
  return {
    pid, id: block.id, text: block.text, review: block.review, active: block.active, pinned: block.pinned,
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

export function matchesTarget(target: Target, pid: string, block: Block | undefined) {
  return pid === target.pid && block?.id === target.id && block.text === target.text &&
    block.review !== "approved" && block.review === target.review &&
    block.active === target.active && block.pinned === target.pinned &&
    target.area.isConnected && target.row.contains(target.area) && !target.area.readOnly &&
    target.area.value === textareaText(target.text);
}

export function replaceSelection(target: Target, phrase: string) {
  return spliceChars(target.text, target.from, target.to, phrase);
}

const path = "/record/dictation";
type Answer = { text: string; final: boolean };

export function recordPhrase(lang: string, names: string[], update: {
  recording: () => void;
  finishing: () => void;
  answer: (answer: Answer) => void;
  failed: (error: unknown) => void;
}) {
  let session: string | undefined;
  let terminal: "finish" | "cancel" | undefined;
  const finishing = new AbortController();
  let finished = false;
  let cleaningUp = false;
  let hasFinalText = false;
  let timer: number;
  let limit: number;

  async function close(op: "finish" | "cancel", token: string) {
    try {
      const response = await apiFetch(BASE + path, {
        signal: op === "finish" ? finishing.signal : undefined,
        method: "POST", keepalive: true, headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ op, session: token }),
      });
      if (op === "cancel") {
        if (!(await coded<{ ok: boolean }>(response)).ok) throw new Error("invalid_dictation");
      } else {
        const answer = await coded<Answer>(response);
        if (finishing.signal.aborted) return;
        if (answer.final !== true || typeof answer.text !== "string") throw new Error("invalid_dictation");
        finished = true;
        hasFinalText = !!answer.text.trim();
        update.answer(answer);
      }
    } catch (error) {
      if (op === "finish") {
        if (finishing.signal.aborted) return;
        cleaningUp = true;
        stop("cancel");
      } else if ((cleaningUp || finishing.signal.aborted) && error instanceof ApiError && error.code === "dictation_session") {
        // Failed recognition and completed finish both consume the server session.
        return;
      }
      update.failed(error);
    }
  }

  function stop(op: "finish" | "cancel") {
    if (finished || terminal === "cancel" || terminal === op) return;
    if (terminal === "finish") finishing.abort();
    terminal = op;
    if (op === "finish") update.finishing();
    window.clearTimeout(timer);
    window.clearTimeout(limit);
    if (session) void close(op, session);
  }

  async function draft() {
    try {
      const answer = await postCoded<Answer>(path, { op: "draft", session });
      if (hasFinalText || (terminal === "cancel" && !cleaningUp)) return;
      if (answer.final !== false || typeof answer.text !== "string") throw new Error("invalid_dictation");
      if (answer.text.trim()) update.answer(answer);
      if (!terminal) timer = window.setTimeout(draft, 1500);
    } catch (error) {
      if (terminal) return;
      cleaningUp = true;
      stop("cancel");
      update.failed(error);
    }
  }

  void postCoded<{ session: string }>(path, { op: "start", lang, names }).then(result => {
    if (!result.session || typeof result.session !== "string") throw new Error("invalid_dictation");
    session = result.session;
    if (terminal) return close(terminal, session);
    update.recording();
    timer = window.setTimeout(draft, 1500);
    // Leave time for the final snapshot before the server's 90-second lease ends.
    limit = window.setTimeout(() => stop("finish"), 85000);
  }).catch(update.failed);
  return stop;
}
