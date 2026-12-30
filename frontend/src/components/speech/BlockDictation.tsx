import { useContext, useEffect, useEffectEvent, useLayoutEffect, useRef, useState, type ReactNode, type RefObject } from "react";
import { useTranslation } from "react-i18next";
import { Mic } from "lucide-react";
import DictationPreview from "../DictationPreview";
import { captureSelection, DictationTarget, matchesTarget, recordPhrase, replaceSelection, sameSelection, tinyAsrPackFailure, type DictationDraft, type Target, type TinyAsrPackFailure } from "../../lib/blockDictation";
import { byPerson, PERSON_ONLY } from "../../lib/person";
import { useEscapeLayer } from "../../lib/escape";
import { textareaText } from "../../lib/textareaSource";
import type { Block, SpeechProject } from "../../lib/speech";
import { errorText } from "../../lib/voices";
import { ASR_LANGUAGES } from "../../lib/asrLanguageChoices";
import DictationPackNotice from "../DictationPackNotice";

export function DictateButton({ pid, block, area, panel }: {
  pid: string; block: Block; area: RefObject<HTMLTextAreaElement | null>; panel: Target["panel"];
}) {
  const open = useContext(DictationTarget);
  const { t } = useTranslation();
  const [invalid, setInvalid] = useState(false);
  if (!open) return null;
  return <>
    <button type="button" aria-haspopup="dialog" disabled={block.review === "approved"}
      className="p-1.5 rounded-md text-[var(--color-muted)] hover:text-[var(--color-accent)] disabled:opacity-40"
      title={t("idea15.title")} aria-label={t("idea15.title")} onMouseDown={event => event.preventDefault()}
      onClick={() => {
        const input = area.current;
        const row = input?.closest("li");
        if (!input || !row) return setInvalid(true);
        try {
          const selection = captureSelection(pid, block, input);
          setInvalid(false);
          open({ ...selection, area: input, row, panel });
        } catch (error) {
          if (!(error instanceof RangeError)) throw error;
          setInvalid(true);
        }
      }}><Mic size={14} /></button>
    {invalid && <span role="alert" className="max-w-40 text-xs text-[var(--color-warn)]">{t("idea15.changed")}</span>}
  </>;
}

type Editor = {
  pid: string;
  blocks: Block[];
  selected: readonly string[];
  edit: (change: (project: SpeechProject) => SpeechProject) => void;
  locate: (project: SpeechProject, id: string) => [number, number] | null;
  flushStrict: () => Promise<void>;
  isCurrent: () => boolean;
  undo: () => void;
  canUndo: boolean;
  subscribe: (listener: () => void) => () => void;
  editorBack: RefObject<HTMLButtonElement | null>;
};

export default function BlockDictation({ children, ...editor }: Editor & { children?: ReactNode }) {
  const [target, setTarget] = useState<Target | null>(null);
  return <DictationTarget.Provider value={target ? null : setTarget}>
    {children}
    {target && target.pid === editor.pid && <Proposal {...editor} target={target} dismiss={() => setTarget(null)} />}
  </DictationTarget.Provider>;
}

type Phase = "setup" | "starting" | "recording" | "finishing" | "review" | "cancelling" | "cancelled" | "failed";

function Proposal({ pid, blocks, selected, edit, locate, flushStrict, isCurrent, undo, canUndo, subscribe, editorBack, target, dismiss }: Editor & { target: Target; dismiss: () => void }) {
  const { t } = useTranslation();
  const [lang, setLang] = useState("");
  const [names, setNames] = useState("");
  const [phase, setPhase] = useState<Phase>("setup");
  const [phrase, setPhrase] = useState("");
  const [draft, setDraft] = useState<DictationDraft | null>(null);
  const [error, setError] = useState("");
  const [packFailure, setPackFailure] = useState<TinyAsrPackFailure | null>(null);
  const [interrupted, setInterrupted] = useState(false);
  const [dialogActive, setDialogActive] = useState(true);
  const restoreFocus = useRef(true);
  const abandoned = useRef(false);
  const stop = useRef<ReturnType<typeof recordPhrase> | null>(null);
  const dialog = useRef<HTMLDialogElement>(null);
  const language = useRef<HTMLSelectElement>(null);
  const finishButton = useRef<HTMLButtonElement>(null);
  const result = useRef<HTMLTextAreaElement>(null);
  const pending = useRef(false);
  const localEdit = useRef<Block | null>(null);
  const unwatch = useRef<(() => void) | null>(null);
  const edited = useRef(false);
  const [applying, setApplying] = useState(false);
  const [committed, setCommitted] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  const block = blocks.find(item => item.id === target.id);
  const [initialSelection] = useState(() => selected.slice());
  const sameBlocks = selected.length === initialSelection.length &&
    selected.every((id, index) => id === initialSelection[index]);
  const valid = sameBlocks && matchesTarget(target, pid, block, committed);
  if (!valid && !interrupted) setInterrupted(true);
  const running = phase === "starting" || phase === "recording" || phase === "finishing";
  const manual = interrupted || !valid;
  const retrySave = committed !== null && !saved && replaceSelection(target, phrase) === committed;
  type Snapshot = { commit: () => Promise<boolean>; checkSaved: () => void };
  const [request, setRequest] = useState<{ resolve: (snapshot: Snapshot) => void } | null>(null);
  // A flush can publish a new editor before React has rendered it.
  const renderedEditor = () => new Promise<Snapshot>(resolve => setRequest({ resolve }));

  useLayoutEffect(() => {
    if (!restoreFocus.current) return;
    const active = document.activeElement;
    if (manual && (!active || active === document.body ||
        (dialog.current?.contains(active) && active.matches(":disabled")))) {
      (result.current ?? language.current)?.focus();
      return;
    }
    if (phase === "setup" || (manual && !interrupted && !applying)) return;
    if (phase === "cancelling" || applying || phase === "finishing") {
      if (interrupted && dialog.current?.contains(document.activeElement) && phase === "finishing") return;
      result.current?.focus();
      return;
    }
    if (interrupted) return;
    if (phase === "recording") finishButton.current?.focus();
    else result.current?.focus();
  }, [phase, interrupted, applying, manual]);
  const button = "rounded-md border border-[var(--color-border)] px-3 py-2 hover:border-[var(--color-accent)] disabled:opacity-40";
  const field = "block w-full rounded-md border border-[var(--color-border)] bg-[var(--color-surface-2)] p-2";

  const selectionIsExpected = useEffectEvent(() =>
    sameSelection(target) || (committed !== null && target.area.value === textareaText(committed)));

  useLayoutEffect(() => {
    language.current?.focus();
    const invalidateTarget = () => {
      abandoned.current = true;
      setInterrupted(true);
      stop.current?.("finish");
    };
    const leave = () => {
      restoreFocus.current = false;
      setDialogActive(false);
      invalidateTarget();
    };
    let resumeDialog = false;
    const suspend = () => {
      resumeDialog ||= restoreFocus.current;
      leave();
    };
    const resume = () => {
      if (!resumeDialog || document.hidden) return;
      resumeDialog = false;
      const active = document.activeElement;
      if (active && active !== document.body && !dialog.current?.contains(active)) return;
      restoreFocus.current = true;
      setDialogActive(true);
      (result.current ?? language.current)?.focus();
    };
    const outside = (event: Event) => {
      const node = event.target;
      if (!(node instanceof Node)) return;
      const inside = !!dialog.current?.contains(node);
      if (!inside) resumeDialog = false;
      restoreFocus.current = inside;
      setDialogActive(inside);
      if (inside || target.row.contains(node) || target.panel.current?.contains(node)) return;
      const list = node instanceof Element && node.closest('[role="listbox"]');
      if (list && list.id) {
        for (const root of [target.row, target.panel.current]) {
          if (root && Array.from(root.querySelectorAll('[role="combobox"][aria-expanded="true"]'))
            .some(input => input.getAttribute("aria-controls") === list.id)) return;
        }
      }
      leave();
    };
    const observer = new MutationObserver(() => {
      if (target.area.isConnected) return;
      observer.disconnect();
      invalidateTarget();
    });
    observer.observe(document.body, { childList: true, subtree: true });
    const visibilityChanged = () => { if (document.hidden) suspend(); else resume(); };
    const cancel = () => stop.current?.("cancel");
    const selectionChanged = () => { if (!selectionIsExpected()) invalidateTarget(); };
    window.addEventListener("blur", suspend);
    window.addEventListener("focus", resume);
    window.addEventListener("pagehide", cancel);
    document.addEventListener("visibilitychange", visibilityChanged);
    document.addEventListener("focusin", outside);
    document.addEventListener("pointerdown", outside, true);
    target.area.addEventListener("input", leave);
    target.area.addEventListener("select", selectionChanged);
    target.area.addEventListener("selectionchange", selectionChanged);
    return () => {
      pending.current = false;
      unwatch.current?.();
      observer.disconnect();
      window.removeEventListener("blur", suspend);
      window.removeEventListener("focus", resume);
      window.removeEventListener("pagehide", cancel);
      document.removeEventListener("visibilitychange", visibilityChanged);
      document.removeEventListener("focusin", outside);
      document.removeEventListener("pointerdown", outside, true);
      target.area.removeEventListener("input", leave);
      target.area.removeEventListener("select", selectionChanged);
      target.area.removeEventListener("selectionchange", selectionChanged);
      cancel();
    };
  }, [target]);

  useLayoutEffect(() => {
    if (!valid) {
      abandoned.current = true;
      stop.current?.("finish");
    }
  }, [valid]);

  const close = () => {
    if (phase === "cancelling") return;
    if (running) {
      stop.current?.("cancel");
      return;
    }
    pending.current = false;
    const active = document.activeElement;
    const ownsFocus = dialog.current?.contains(active) || active === document.body;
    dismiss();
    if (!ownsFocus) return;
    if (!abandoned.current && restoreFocus.current && target.area.isConnected) target.area.focus();
    else editorBack.current?.focus({ preventScroll: true });
  };
  useEscapeLayer(close, dialogActive);

  const matchesEdit = (candidate: Block | undefined) =>
    matchesTarget(target, pid, candidate, committed) && (committed === null ||
      (candidate?.text === committed && target.area.value === textareaText(committed)));

  const watchFailedEdit = () => {
    if (!pending.current || !localEdit.current) return;
    unwatch.current?.();
    unwatch.current = subscribe(() => { localEdit.current = null; });
  };

  const apply = async () => {
    if (pending.current || manual || saved || !phrase.trim()) return;
    if (!matchesEdit(block)) {
      setInterrupted(true);
      return;
    }
    if (committed === null && phrase === target.selected) {
      close();
      return;
    }
    pending.current = true;
    setApplying(true);
    setError("");
    try {
      if (committed === null || retrySave) {
        unwatch.current?.();
        await flushStrict();
      }
      if (!pending.current) return;
      if (!retrySave) {
        const editor = await renderedEditor();
        if (!pending.current || !(await editor.commit())) return;
      }
      if (!pending.current) return;
      setSaved(true);
      setApplying(false);
      const editor = await renderedEditor();
      if (pending.current) editor.checkSaved();
    } catch (cause) {
      watchFailedEdit();
      setError(errorText(cause));
    } finally {
      pending.current = false;
      setRequest(null);
      setApplying(false);
    }
  };

  const commit = async () => {
    if (manual) return false;
    // edit pushes history before invoking the callback. Check the writer's published identity first.
    const revising = committed !== null;
    const current = revising ? canUndo && localEdit.current === block : isCurrent();
    if (!current || !matchesEdit(block)) {
      setInterrupted(true);
      return false;
    }
    const replacement = replaceSelection(target, phrase);
    if (revising) {
      unwatch.current?.();
      // Undo queues the PUT in a microtask. Replace the same history entry synchronously before it runs.
      undo();
    }
    localEdit.current = null;
    let applied = replacement === target.text;
    if (!applied) edit(project => {
      const at = locate(project, target.id);
      const actual = at && project.chapters[at[0]].blocks[at[1]];
      if (actual && actual.text === target.text && matchesTarget(target, pid, actual, committed)) {
        actual.text = replacement;
        localEdit.current = actual;
        applied = true;
      }
      return project;
    });
    if (!applied) {
      setInterrupted(true);
      return false;
    }
    setCommitted(replacement);
    await flushStrict();
    return true;
  };

  const checkSaved = () => {
    if (!isCurrent() || committed === null || block?.text !== committed || !valid ||
        target.area.value !== textareaText(committed)) {
      setInterrupted(true);
      return;
    }
    close();
  };
  useEffect(() => {
    request?.resolve({ commit, checkSaved });
  });

  return <dialog open ref={dialog} aria-label={t("idea15.title")} onClick={event => event.stopPropagation()}
    onClickCapture={() => { restoreFocus.current = true; setDialogActive(true); }}
    onKeyDown={event => event.stopPropagation()}
    className="fixed inset-x-0 top-auto bottom-3 z-40 mx-auto max-h-[90dvh] w-[min(94vw,34rem)] overflow-y-auto rounded-xl glass-panel text-[var(--color-text)] p-4 space-y-3 text-sm">
    <h2 className="font-semibold">{t("idea15.title")}</h2>
    <p className="max-h-28 overflow-auto whitespace-pre-wrap wrap-anywhere" tabIndex={0}>
      {target.before.slice(-120)}<mark>{target.selected || "│"}</mark>{target.after.slice(0, 120)}
    </p>
    {phase === "setup" && <>
      <label className="block">{t("idea15.language")}
        <select ref={language} className={field} value={lang} onChange={event => setLang(event.target.value)}>
          <option value="" disabled>—</option>
          {ASR_LANGUAGES.map(code => <option key={code} value={code}>{code === "auto" ? t("speech.langAuto") : code.toUpperCase()}</option>)}
        </select>
      </label>
      <label className="block">{t("idea15.names")}
        <input data-mcp-secret="" className={field} maxLength={1500} value={names} onChange={event => setNames(event.target.value)} />
      </label>
    </>}
    <p role="status">{t(`idea15.${phase}`)}</p>
    {phase !== "setup" && <textarea ref={result} data-mcp-secret="" aria-label={t("idea15.review")} className={field} rows={3}
      style={phase === "recording" && draft?.text ? { display: "none" } : undefined}
      readOnly={running || phase === "cancelling" || applying} value={phrase} onChange={event => {
        edited.current = true;
        setPhrase(event.target.value);
      }} />}
    {phase === "recording" && draft && draft.text && <DictationPreview draft={draft} />}
    {manual && <p role="alert" className="text-[var(--color-warn)]">{t("idea15.changed")}</p>}
    {error && <p role="alert" className="wrap-anywhere text-[var(--color-warn)]">{error}</p>}
    {packFailure && <DictationPackNotice failure={packFailure} />}
    <div className="flex flex-wrap gap-2">
      {phase === "setup" && <button type="button" {...PERSON_ONLY} className={button} disabled={!lang || manual}
        onClick={event => {
          if (!byPerson(event) || !lang || stop.current || manual || !matchesTarget(target, pid, block)) return;
          setPhase("starting");
          setError("");
          setPackFailure(null);
          stop.current = recordPhrase(lang, names.split(",").map(name => name.trim()).filter(Boolean), {
            recording: () => setPhase("recording"),
            finishing: () => setPhase("finishing"),
            cancelling: () => { setDraft(null); setPhase("cancelling"); },
            cancelled: () => { setDraft(null); setPhase("cancelled"); },
            answer: answer => {
              if (!answer.final) {
                setDraft({ ...answer, final: false });
                if (!edited.current) setPhrase(answer.text);
              } else {
                setDraft(null);
                if (!edited.current && answer.text.trim()) setPhrase(answer.text);
                setPhase(answer.text.trim() ? "review" : "failed");
              }
            },
            failed: cause => {
              setDraft(null);
              const pack = tinyAsrPackFailure(cause);
              if (pack) {
                setPackFailure(pack);
                setError("");
                setPhase("failed");
                return;
              }
              setPackFailure(null);
              const code = errorText(cause);
              switch (code) {
                case "invalid_dictation": case "dictation_asr": case "dictation_session":
                case "record_busy": case "record_failed": case "mic_only_person": case "cancel_timeout":
                  setError(t(`idea15.${code}`));
                  break;
                default: setError(code);
              }
              setPhase("failed");
            },
          });
        }}>{t("idea15.start")}</button>}
      {phase === "recording" && <button ref={finishButton} type="button" className={button} onClick={() => stop.current?.("finish")}>{t("idea15.finish")}</button>}
      {phase === "review" && <button type="button" {...PERSON_ONLY} className={button} disabled={applying || saved || manual || !phrase.trim()}
        onClick={event => { if (byPerson(event)) void apply(); }}>{retrySave && !applying ? t("idea15.retrySave") : t("idea15.apply")}</button>}
      <button type="button" className={button} disabled={phase === "cancelling"} onClick={close}>
        {running ? t("idea15.cancel") : t("a11y.close")}
      </button>
    </div>
  </dialog>;
}
