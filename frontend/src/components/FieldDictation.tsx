import { useLayoutEffect, useRef, useState, type RefObject } from "react";
import { Mic, Square, X } from "lucide-react";
import { useTranslation } from "react-i18next";
import DictationPreview from "./DictationPreview";
import { recordPhrase, tinyAsrPackFailure, type DictationDraft, type TinyAsrPackFailure } from "../lib/blockDictation";
import { useEscapeLayer } from "../lib/escape";
import { byPerson, PERSON_ONLY } from "../lib/person";
import { textareaSourceRange, textareaText } from "../lib/textareaSource";
import { errorText } from "../lib/voices";
import DictationPackNotice from "./DictationPackNotice";

type Props = {
  area: RefObject<HTMLTextAreaElement | null>;
  value: string;
  onChange: (value: string) => void;
  targetKey: string;
  mcpRedactedSample?: boolean;
  privateProse?: boolean;
  clipFilename?: string;
  lang?: string;
  disabled?: boolean;
};

type Session = {
  input: HTMLTextAreaElement;
  key: string;
  value: string;
  start: number;
  end: number;
  stop: ReturnType<typeof recordPhrase>;
  cancelled: boolean;
};

function editable(input: HTMLTextAreaElement, { mcpRedactedSample, privateProse, clipFilename }: Props) {
  if (!(input instanceof HTMLTextAreaElement)) return false;
  const ariaLabel = input.getAttribute("aria-label");
  const fieldLabel = clipFilename ? ariaLabel?.replace(clipFilename, "") : ariaLabel;
  const allowedPrivateProse = privateProse === true && mcpRedactedSample === true &&
    input.hasAttribute("data-dictation-prose") && input.hasAttribute("data-mcp-secret");
  return input.isConnected && !input.readOnly &&
    !input.disabled && !input.matches(":disabled") &&
    !input.closest("[inert],[data-secret],[aria-disabled=true],[aria-readonly=true]") &&
    (!input.parentElement?.closest("[data-mcp-secret]") || allowedPrivateProse) &&
    input.hasAttribute("data-mcp-secret") === !!mcpRedactedSample &&
    ![input.name, input.id, input.autocomplete, input.getAttribute("type"), fieldLabel]
      .some(label => label && /password|passwd|secret|token|api[-_ ]?key|private[-_ ]?key|^key$|парол|ключ/i.test(label));
}

function matches(session: Session, props: Props) {
  const { input, value, start, end } = session;
  return !session.cancelled && !props.disabled && !document.hidden && props.targetKey === session.key &&
    props.area.current === input && editable(input, props) && props.value === value &&
    input.value === textareaText(value) && input.selectionStart === start && input.selectionEnd === end;
}

type Phase = "starting" | "recording" | "finishing" | "cancelling";

export default function FieldDictation(props: Props) {
  const { area, value, targetKey, lang = "auto", disabled } = props;
  const { t } = useTranslation();
  const controls = useRef<HTMLSpanElement>(null);
  const preview = useRef<HTMLSpanElement>(null);
  const latest = useRef(props);
  const active = useRef<Session | null>(null);
  const composing = useRef<HTMLTextAreaElement | null>(null);
  const caret = useRef<{ input: HTMLTextAreaElement; value: string; offset: number } | null>(null);
  const [phase, setPhase] = useState<Phase | null>(null);
  const [error, setError] = useState("");
  const [draft, setDraft] = useState<DictationDraft | null>(null);
  const [packFailure, setPackFailure] = useState<TinyAsrPackFailure | null>(null);

  function cancel() {
    const session = active.current;
    if (!session || session.cancelled) return;
    session.cancelled = true;
    setDraft(null);
    session.stop("cancel");
  }
  useEscapeLayer(cancel, !!phase, false);

  useLayoutEffect(() => {
    latest.current = props;
    const input = area.current;
    const session = active.current;
    if (session && !matches(session, props)) cancel();
    const pending = caret.current;
    caret.current = null;
    if (pending && input === pending.input && value === pending.value && input.value === textareaText(value)) {
      input.setSelectionRange(pending.offset, pending.offset);
    }
    if (!input) return;
    const begin = () => { composing.current = input; cancel(); };
    const end = () => { composing.current = null; };
    input.addEventListener("compositionstart", begin);
    input.addEventListener("compositionend", end);
    return () => {
      input.removeEventListener("compositionstart", begin);
      input.removeEventListener("compositionend", end);
    };
  });

  useLayoutEffect(() => () => {
    const session = active.current;
    active.current = null;
    session?.stop("cancel");
  }, []);

  useLayoutEffect(() => {
    const session = active.current;
    if (!phase || !session) return;
    const { input } = session;
    const check = () => { if (!matches(session, latest.current)) cancel(); };
    const outside = (event: Event) => {
      if (event.target !== input && event.target instanceof Node && !controls.current?.contains(event.target) && !preview.current?.contains(event.target)) cancel();
    };
    const observer = new MutationObserver(check);
    observer.observe(document.body, { subtree: true, childList: true, attributes: true,
      attributeFilter: ["disabled", "readonly", "inert", "data-mcp-secret", "data-dictation-prose", "aria-disabled", "aria-readonly"] });
    input.addEventListener("input", cancel);
    input.addEventListener("select", check);
    input.addEventListener("selectionchange", check);
    document.addEventListener("focusin", outside, true);
    document.addEventListener("pointerdown", outside, true);
    document.addEventListener("visibilitychange", check);
    window.addEventListener("blur", cancel);
    window.addEventListener("pagehide", cancel);
    return () => {
      observer.disconnect();
      input.removeEventListener("input", cancel);
      input.removeEventListener("select", check);
      input.removeEventListener("selectionchange", check);
      document.removeEventListener("focusin", outside, true);
      document.removeEventListener("pointerdown", outside, true);
      document.removeEventListener("visibilitychange", check);
      window.removeEventListener("blur", cancel);
      window.removeEventListener("pagehide", cancel);
    };
  }, [phase]);

  function toggle() {
    if (active.current) {
      if (phase === "starting" || phase === "recording") active.current.stop("finish");
      return;
    }
    const input = area.current;
    if (!input || disabled || document.hidden || composing.current === input || !editable(input, props)) return;
    const start = input.selectionStart;
    const end = input.selectionEnd;
    let from: number, to: number;
    try {
      [from, to] = textareaSourceRange(value, input.value, start, end);
    } catch (cause) {
      if (!(cause instanceof RangeError)) throw cause;
      setError(t("fieldDictation.changed"));
      return;
    }

    setError("");
    setDraft(null);
    setPackFailure(null);
    setPhase("starting");
    const session: Session = {
      input, key: targetKey, value, start, end, cancelled: false,
      stop: recordPhrase(lang, [], {
        recording: () => { if (active.current === session) setPhase("recording"); },
        finishing: () => { if (active.current === session) setPhase("finishing"); },
        cancelling: () => { if (active.current === session) setPhase("cancelling"); },
        cancelled: () => {
          if (active.current !== session) return;
          active.current = null;
          setDraft(null);
          setPhase(null);
        },
        failed: cause => {
          if (active.current !== session) return;
          active.current = null;
          setDraft(null);
          setPhase(null);
          const pack = tinyAsrPackFailure(cause);
          if (pack) {
            setPackFailure(pack);
            setError("");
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
        },
        answer: answer => {
          if (active.current !== session || session.cancelled) return;
          if (!answer.final) {
            if (matches(session, latest.current)) setDraft({ ...answer, final: false });
            return;
          }
          active.current = null;
          setDraft(null);
          setPhase(null);
          if (!matches(session, latest.current)) return;
          const phrase = textareaText(answer.text);
          if (!phrase.trim()) return setError(t("fieldDictation.empty"));
          const next = value.slice(0, from) + phrase + value.slice(to);
          if (next === value) return;
          const normalized = textareaText(next);
          if (input.maxLength >= 0 && normalized.length > input.maxLength) return setError(t("fieldDictation.limit"));
          input.focus({ preventScroll: true });
          if (!matches(session, latest.current) || document.activeElement !== input) return;
          // WebView2 keeps insertText in native undo history. Deliver the literal source to React only once.
          if (document.queryCommandSupported?.("insertText")) {
            const intercept = (event: Event) => event.stopPropagation();
            input.addEventListener("input", intercept);
            try {
              if (!document.execCommand("insertText", false, phrase) || input.value !== normalized) {
                setError(t("fieldDictation.changed"));
                return;
              }
            } finally {
              input.removeEventListener("input", intercept);
            }
          }
          caret.current = { input, value: next, offset: start + phrase.length };
          latest.current.onChange(next);
        },
      }),
    };
    active.current = session;
  }

  const label = phase ? t("fieldDictation.finish") : t("fieldDictation.start");
  const button = "inline-flex items-center justify-center rounded-md p-2 hover:bg-[var(--color-surface-2)] focus-visible:outline-2 focus-visible:outline-[var(--color-accent)] disabled:opacity-40";
  return <span ref={controls} {...(props.privateProse ? { "data-mcp-secret": "" } : {})} className="relative inline-flex flex-wrap items-center gap-1 text-xs"
    onKeyDown={event => event.stopPropagation()} onMouseDown={event => event.preventDefault()}
    onClick={event => event.stopPropagation()}>
    <button type="button" {...PERSON_ONLY} aria-label={label} title={label} aria-pressed={!!phase}
      className={button + (phase ? " text-[var(--color-bad)]" : " text-[var(--color-accent)]")}
      disabled={disabled || phase === "finishing" || phase === "cancelling"}
      onClick={event => { if (byPerson(event)) toggle(); }}>
      {phase ? <Square size={16} /> : <Mic size={16} />}
    </button>
    {phase && <>
      <span role="status">{t(`idea15.${phase}`)}</span>
      <button type="button" className={button} title={t("idea15.cancel")} aria-label={t("idea15.cancel")}
        disabled={phase === "cancelling"} onClick={cancel}><X size={16} /></button>
    </>}
    {draft && draft.text && <DictationPreview draft={draft} anchor={controls} popup={preview} />}
    {packFailure && <DictationPackNotice failure={packFailure} />}
    {error && <span role="alert" className="wrap-anywhere text-[var(--color-warn)]">{error}</span>}
  </span>;
}
