import { useContext, useEffect, useEffectEvent, useLayoutEffect, useRef, useState, type ReactNode, type RefObject } from "react";
import { useTranslation } from "react-i18next";
import { Mic } from "lucide-react";
import { captureSelection, DictationTarget, matchesTarget, recordPhrase, replaceSelection, type Target } from "../../lib/blockDictation";
import { byPerson, PERSON_ONLY } from "../../lib/person";
import { useEscapeLayer } from "../../lib/escape";
import type { Block, SpeechProject } from "../../lib/speech";
import { errorText } from "../../lib/voices";
import { LANG_CHOICES } from "./langs";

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
  edit: (change: (project: SpeechProject) => SpeechProject) => void;
  locate: (project: SpeechProject, id: string) => [number, number] | null;
  flushStrict: () => Promise<void>;
  isCurrent: () => boolean;
};

export default function BlockDictation({ children, ...editor }: Editor & { children?: ReactNode }) {
  const [target, setTarget] = useState<Target | null>(null);
  return <DictationTarget.Provider value={target ? null : setTarget}>
    {children}
    {target && target.pid === editor.pid && <Proposal {...editor} target={target} dismiss={() => setTarget(null)} />}
  </DictationTarget.Provider>;
}

type Phase = "setup" | "starting" | "recording" | "finishing" | "review" | "cancelled" | "failed";

function Proposal({ pid, blocks, edit, locate, flushStrict, isCurrent, target, dismiss }: Editor & { target: Target; dismiss: () => void }) {
  const { t } = useTranslation();
  const [lang, setLang] = useState("");
  const [names, setNames] = useState("");
  const [phase, setPhase] = useState<Phase>("setup");
  const [phrase, setPhrase] = useState("");
  const [error, setError] = useState("");
  const [interrupted, setInterrupted] = useState(false);
  const [dialogActive, setDialogActive] = useState(true);
  const restoreFocus = useRef(true);
  const stop = useRef<ReturnType<typeof recordPhrase> | null>(null);
  const dialog = useRef<HTMLDialogElement>(null);
  const language = useRef<HTMLSelectElement>(null);
  const cancelButton = useRef<HTMLButtonElement>(null);
  const result = useRef<HTMLTextAreaElement>(null);
  const pending = useRef(false);
  const edited = useRef(false);
  const [applying, setApplying] = useState(false);
  const block = blocks.find(item => item.id === target.id);
  const valid = matchesTarget(target, pid, block);
  const running = phase === "starting" || phase === "recording" || phase === "finishing";
  const manual = interrupted || !valid;
  const [ready, setReady] = useState(false);

  useLayoutEffect(() => {
    if (phase === "setup" || interrupted || !restoreFocus.current) return;
    if (running) cancelButton.current?.focus();
    else result.current?.focus();
  }, [phase, running, interrupted]);
  const button = "rounded-md border border-[var(--color-border)] px-3 py-2 hover:border-[var(--color-accent)] disabled:opacity-40";
  const field = "block w-full rounded-md border border-[var(--color-border)] bg-[var(--color-surface-2)] p-2";

  useLayoutEffect(() => {
    language.current?.focus();
    const leave = () => {
      restoreFocus.current = false;
      setDialogActive(false);
      setInterrupted(true);
      stop.current?.("finish");
    };
    const outside = (event: Event) => {
      const node = event.target;
      if (!(node instanceof Node)) return;
      const inside = !!dialog.current?.contains(node);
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
    const changed = () => { if (!target.area.isConnected) leave(); };
    const observer = new MutationObserver(changed);
    observer.observe(document.body, { childList: true, subtree: true });
    const hidden = () => { if (document.hidden) leave(); };
    const cancel = () => stop.current?.("cancel");
    window.addEventListener("blur", leave);
    window.addEventListener("pagehide", cancel);
    document.addEventListener("visibilitychange", hidden);
    document.addEventListener("focusin", outside);
    document.addEventListener("pointerdown", outside, true);
    target.area.addEventListener("input", leave);
    return () => {
      pending.current = false;
      observer.disconnect();
      window.removeEventListener("blur", leave);
      window.removeEventListener("pagehide", cancel);
      document.removeEventListener("visibilitychange", hidden);
      document.removeEventListener("focusin", outside);
      document.removeEventListener("pointerdown", outside, true);
      target.area.removeEventListener("input", leave);
      cancel();
    };
  }, [target]);

  useLayoutEffect(() => {
    if (!valid) {
      setInterrupted(true);
      stop.current?.("finish");
    }
  }, [valid]);

  const close = () => {
    if (running) {
      stop.current?.("cancel");
      setPhase("cancelled");
      return;
    }
    pending.current = false;
    dismiss();
    if (restoreFocus.current && target.area.isConnected) target.area.focus();
  };
  useEscapeLayer(close, dialogActive);

  const apply = async () => {
    if (pending.current || manual || !phrase.trim() || !matchesTarget(target, pid, block)) return;
    pending.current = true;
    setApplying(true);
    setError("");
    try {
      // Render the flushed snapshot before checking its identity against the writer.
      await flushStrict();
      setReady(true);
    } catch (cause) {
      setError(errorText(cause));
      pending.current = false;
      setApplying(false);
    }
  };

  const commit = useEffectEvent(async () => {
    setReady(false);
    try {
      if (!pending.current || manual) return;
      // edit pushes history before invoking the callback. Check the writer's published identity first.
      if (!isCurrent() || !matchesTarget(target, pid, block)) {
        setInterrupted(true);
        return;
      }
      let applied = false;
      edit(project => {
        const at = locate(project, target.id);
        const actual = at && project.chapters[at[0]].blocks[at[1]];
        if (actual && matchesTarget(target, pid, actual)) {
          actual.text = replaceSelection(target, phrase);
          applied = true;
        }
        return project;
      });
      if (!applied) {
        setInterrupted(true);
        return;
      }
      await flushStrict();
      if (pending.current) close();
    } catch (cause) {
      setError(errorText(cause));
    } finally {
      pending.current = false;
      setApplying(false);
    }
  });
  useEffect(() => {
    if (ready) void commit();
  }, [ready]);

  return <dialog open ref={dialog} aria-label={t("idea15.title")} onClick={event => event.stopPropagation()}
    onClickCapture={() => { restoreFocus.current = true; setDialogActive(true); }}
    onKeyDown={event => event.stopPropagation()}
    className="fixed inset-x-0 top-auto bottom-3 z-[60] mx-auto max-h-[90dvh] w-[min(94vw,34rem)] overflow-y-auto rounded-xl glass-panel text-[var(--color-text)] p-4 space-y-3 text-sm">
    <h2 className="font-semibold">{t("idea15.title")}</h2>
    <p className="max-h-28 overflow-auto whitespace-pre-wrap wrap-anywhere" tabIndex={0}>
      {target.before.slice(-120)}<mark>{target.selected || "│"}</mark>{target.after.slice(0, 120)}
    </p>
    {phase === "setup" && <>
      <label className="block">{t("idea15.language")}
        <select ref={language} className={field} value={lang} onChange={event => setLang(event.target.value)}>
          <option value="" disabled>—</option>
          {LANG_CHOICES.map(code => <option key={code} value={code}>{code === "auto" ? t("speech.langAuto") : code.toUpperCase()}</option>)}
        </select>
      </label>
      <label className="block">{t("idea15.names")}
        <input data-mcp-secret="" className={field} maxLength={1500} value={names} onChange={event => setNames(event.target.value)} />
      </label>
    </>}
    <p role="status">{t(`idea15.${phase}`)}</p>
    {phase !== "setup" && <textarea ref={result} data-mcp-secret="" aria-label={t("idea15.review")} className={field} rows={3}
      readOnly={running || applying} value={phrase} onChange={event => {
        edited.current = true;
        setPhrase(event.target.value);
      }} />}
    {manual && <p role="alert" className="text-[var(--color-warn)]">{t("idea15.changed")}</p>}
    {error && <p role="alert" className="wrap-anywhere text-[var(--color-warn)]">{error}</p>}
    <div className="flex flex-wrap gap-2">
      {phase === "setup" && <button type="button" {...PERSON_ONLY} className={button} disabled={!lang || manual}
        onClick={event => {
          if (!byPerson(event) || !lang || stop.current || manual || !matchesTarget(target, pid, block)) return;
          setPhase("starting");
          stop.current = recordPhrase(lang, names.split(",").map(name => name.trim()).filter(Boolean), {
            recording: () => setPhase("recording"),
            finishing: () => setPhase("finishing"),
            answer: answer => {
              if (!edited.current && answer.text.trim()) setPhrase(answer.text);
              if (answer.final) setPhase(answer.text.trim() ? "review" : "failed");
            },
            failed: cause => {
              const code = errorText(cause);
              switch (code) {
                case "invalid_dictation": case "dictation_asr": case "dictation_session":
                case "record_busy": case "record_failed": case "mic_only_person":
                  setError(t(`idea15.${code}`));
                  break;
                default: setError(code);
              }
              setPhase("failed");
            },
          });
        }}>{t("idea15.start")}</button>}
      {phase === "recording" && <button type="button" className={button} onClick={() => stop.current?.("finish")}>{t("idea15.finish")}</button>}
      {phase === "review" && <button type="button" {...PERSON_ONLY} className={button} disabled={applying || manual || !phrase.trim()}
        onClick={event => { if (byPerson(event)) void apply(); }}>{t("idea15.apply")}</button>}
      <button ref={cancelButton} type="button" className={button} onClick={close}>
        {running ? t("idea15.cancel") : t("a11y.close")}
      </button>
    </div>
  </dialog>;
}
