import { useLayoutEffect, useRef, useState, type RefObject } from "react";
import { LoaderCircle, Mic } from "lucide-react";
import { useTranslation } from "react-i18next";
import DictationPreview, { InFieldPreview } from "./DictationPreview";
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
  /** Don't advance a form with text that is still being dictated. */
  onActivity?: (target: string, active: boolean) => void;
  /** Share grid cell 1/1 with a textarea. Extra status, controls and errors use the next row. */
  inset?: boolean;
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

// Disabling a keyboard-focused stop button can otherwise blur and commit a transcript row.
function restoreFieldFocus(button: HTMLButtonElement | null, input: HTMLTextAreaElement) {
  if (document.activeElement === button) input.focus({ preventScroll: true });
}

type Phase = "starting" | "recording" | "finishing" | "cancelling";

export default function FieldDictation(props: Props) {
  const { area, value, targetKey, lang = "auto", disabled } = props;
  const { t } = useTranslation();
  const controls = useRef<HTMLSpanElement>(null);
  const preview = useRef<HTMLSpanElement>(null);
  const mic = useRef<HTMLButtonElement>(null);
  const latest = useRef(props);
  const active = useRef<Session | null>(null);
  const composing = useRef<HTMLTextAreaElement | null>(null);
  const caret = useRef<{ input: HTMLTextAreaElement; value: string; offset: number } | null>(null);
  const [phase, setPhase] = useState<Phase | null>(null);
  const [error, setError] = useState("");
  const [draft, setDraft] = useState<DictationDraft | null>(null);
  const [range, setRange] = useState({ start: 0, end: 0 });
  const [packFailure, setPackFailure] = useState<TinyAsrPackFailure | null>(null);
  const { onActivity } = props;
  const dictating = phase !== null;
  useLayoutEffect(() => {
    if (!dictating || !onActivity) return;
    onActivity(targetKey, true);
    return () => onActivity(targetKey, false);
  }, [dictating, onActivity, targetKey]);

  // Only reserve a gutter when a non-overlay scrollbar is actually taking up space.
  // Content-box changes cover text overflow, zoom and manual resizing without polling.
  useLayoutEffect(() => {
    const input = area.current;
    const container = controls.current;
    if (!props.inset || !input || !container || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => {
      const css = getComputedStyle(input);
      const borders = parseFloat(css.borderLeftWidth) + parseFloat(css.borderRightWidth);
      // offsetWidth and clientWidth round independently at non-integer page zoom.
      const gutter = input.offsetWidth - input.clientWidth - Math.round(borders);
      container.style.setProperty("--dictation-gutter", gutter > 1 ? `${gutter}px` : "0px");
      // Leave the native resize grip clickable even at the field's minimum height.
      const grip = css.resize !== "none" && input.offsetHeight < 52 && gutter <= 1;
      container.style.setProperty("--dictation-clip", grip ? "polygon(-3px -3px,35px -3px,35px 21px,21px 35px,-3px 35px)" : "none");
    });
    observer.observe(input);
    return () => observer.disconnect();
  }, [area, props.inset]);

  function cancel() {
    const session = active.current;
    if (!session || session.cancelled) return;
    session.cancelled = true;
    restoreFieldFocus(mic.current, session.input);
    setDraft(null);
    session.stop("cancel");
  }
  useEscapeLayer(cancel, !!phase, false);

  useLayoutEffect(() => {
    if (latest.current.targetKey !== targetKey || latest.current.lang !== props.lang) {
      setError("");
      setPackFailure(null);
      cancel();
    }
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
    mic.current?.style.removeProperty("--mic-level");
    setRange({ start, end });
    setPhase("starting");
    const session: Session = {
      input, key: targetKey, value, start, end, cancelled: false,
      stop: recordPhrase(lang, [], {
        recording: () => { if (active.current === session) setPhase("recording"); },
        level: value => {
          if (active.current === session && !session.cancelled) {
            // The only animated element is the rim. No editor render on a meter tick.
            mic.current?.style.setProperty("--mic-level", String(value));
          }
        },
        finishing: () => {
          if (active.current === session) {
            restoreFieldFocus(mic.current, session.input);
            setPhase("finishing");
          }
        },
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
          if (latest.current.targetKey !== targetKey || latest.current.lang !== props.lang) return;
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

  const waiting = phase === "finishing" || phase === "cancelling";
  const label = waiting ? t(`idea15.${phase}`) : phase ? t("fieldDictation.finish") : t("fieldDictation.start");
  const button = "inline-flex size-8 shrink-0 items-center justify-center rounded-full focus-visible:outline-2 focus-visible:outline-[var(--color-accent)] disabled:opacity-40 motion-safe:transition-[background-color,color,opacity] motion-safe:duration-[110ms] motion-safe:ease-out";
  const idle = " text-[var(--color-muted)] opacity-80 enabled:hover:opacity-100 enabled:hover:bg-[var(--color-text)]/10 enabled:hover:text-[var(--color-text)] focus-visible:opacity-100 focus-visible:text-[var(--color-text)]";
  const activeTone = " dictation-live text-[var(--color-bad)]";
  const glyph = "col-start-1 row-start-1 motion-safe:transition-[opacity,scale] motion-safe:duration-[110ms] motion-safe:ease-out";
  // Same inset on both sides. The 32px start/stop target is centred on the first line.
  const placement = props.inset ? " col-start-1 row-start-1 self-start justify-self-end mt-[3px] mr-[calc(3px+var(--dictation-gutter,0px))] [clip-path:var(--dictation-clip)]" : "";
  return <span ref={controls} {...(props.privateProse ? { "data-mcp-secret": "" } : {})} className={props.inset ? "contents text-xs" : "relative inline-flex flex-wrap items-center gap-1 text-xs"}
    onKeyDown={event => event.stopPropagation()} onMouseDown={event => event.preventDefault()}
    onClick={event => event.stopPropagation()}>
    <button ref={mic} type="button" {...PERSON_ONLY} aria-label={label}
      title={phase && !waiting ? t("fieldDictation.activeHint", { stop: label }) : label}
      className={button + " relative" + placement + (phase ? activeTone : idle)}
      disabled={disabled || waiting}
      onClick={event => { if (byPerson(event)) toggle(); }}>
      {phase === "recording" && <span aria-hidden="true" className="dictation-signal" />}
      <span aria-hidden="true" className="relative grid place-items-center">
        <Mic size={17} strokeWidth={1.8} className={glyph + (phase ? " opacity-0 motion-safe:scale-90" : "")} />
        <span className={glyph + " size-[10px] rounded-[2.5px] bg-current" + (phase && !waiting ? "" : " opacity-0 motion-safe:scale-75")} />
        {waiting && <LoaderCircle size={17} className="col-start-1 row-start-1 motion-safe:animate-spin" />}
      </span>
    </button>
    {props.inset && phase && phase !== "cancelling" && <InFieldPreview area={area} draft={draft} text={textareaText(value)} {...range}
      placeholder={phase === "recording" ? t("voiceGate.speakNow") : t(`idea15.${phase}`)} />}
    {phase && <span role="status" className={props.inset ? "sr-only" : undefined}>{t(`idea15.${phase}`)}</span>}
    {!props.inset && draft?.text && <DictationPreview draft={draft} anchor={controls} popup={preview} />}
    {packFailure && <DictationPackNotice failure={packFailure} />}
    {error && <span role="alert" className="wrap-anywhere text-[var(--color-warn)]">{error}</span>}
  </span>;
}
