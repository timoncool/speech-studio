import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { X } from "lucide-react";
import { recognitionGeneration, snapshotRev } from "../../lib/api";
import { applyTerms, compareTerms, localEngines, phrase, recordingKey, sameRecording, validConflict, validPreview, type Difference, type RangeRequest } from "../../lib/compareAsr";
import { useEscapeLayer } from "../../lib/escape";
import { followJob } from "../../lib/followJob";
import { listenApi, tokensOf, type ListenProject } from "../../lib/listen";
import type { useListenProject } from "../../lib/useSpeechProject";
import { errorText } from "../../lib/voices";
import type { Selection } from "./Transcript";

type Props = {
  pid: string; editor: ReturnType<typeof useListenProject>; selection: NonNullable<Selection>;
  hidden: Set<string>; editedLines: Set<string>; onClose: () => void; onApplied: () => void;
};
type Review = { pid: string; base: ListenProject; request: RangeRequest; rows: Difference[]; readOnly: boolean };

export default function CompareAsr(props: Props) {
  const project = props.editor.project;
  if (!project) return null;
  return <RecordingComparison key={JSON.stringify([props.pid, recordingKey(project)])} {...props} />;
}

function RecordingComparison({ pid, editor, selection, hidden, editedLines, onClose, onApplied }: Props) {
  const { t, i18n } = useTranslation();
  const panel = useRef<HTMLDialogElement>(null);
  const alert = useRef<HTMLParagraphElement>(null);
  const current = useRef(editor);
  const serial = useRef(0);
  const committing = useRef(false);
  const project = editor.project!;
  const [initial] = useState(() => {
    const tokens = tokensOf(project.lines);
    return tokens.slice(Math.min(selection.anchor, selection.focus), Math.max(selection.anchor, selection.focus) + 1);
  });
  const start = initial[0]?.start;
  const end = initial.at(-1)?.end;
  const [engine, setEngine] = useState<RangeRequest["engine"]>(() =>
    localEngines.find(value => value === project.settings.engine) ?? "whisper");
  const [lang, setLang] = useState(project.settings.lang || "auto");
  const [pending, setPending] = useState<number>();
  const [busy, setBusy] = useState(false);
  const [review, setReview] = useState<Review>();
  const [invalidated, setInvalidated] = useState(false);
  const stale = invalidated || !!review && (review.readOnly || review.base !== project || !editor.isDiagnosticCurrent());
  const [remote, setRemote] = useState<ListenProject>();
  const [error, setError] = useState("");
  const [choices, setChoices] = useState(new Set<number>());
  useEscapeLayer(onClose);

  useLayoutEffect(() => {
    const dialog = panel.current!;
    const previous = document.activeElement;
    dialog.showModal();
    return () => {
      serial.current = 0;
      dialog.close();
      if (previous instanceof HTMLElement) previous.focus();
    };
  }, []);

  useLayoutEffect(() => {
    current.current = editor;
  }, [editor]);

  useLayoutEffect(() => {
    if (!review) return;
    return editor.diagnosticActivity.subscribe(() => {
      const latest = current.current;
      if (!committing.current && (latest.project !== review.base || !latest.isDiagnosticCurrent())) setInvalidated(true);
    });
  }, [editor.diagnosticActivity, review]);

  useEffect(() => { if (error || stale) alert.current?.focus(); }, [error, stale]);

  async function run() {
    if (busy || editor.conflict || end === undefined || !(start >= 0 && end > start && end <= project.duration)) return;
    const ticket = ++serial.current;
    setBusy(true);
    setError("");
    setReview(undefined);
    setRemote(undefined);
    setInvalidated(false);
    try {
      await editor.flushStrict();
      if (serial.current === ticket) setPending(ticket);
    } catch (problem) {
      if (serial.current === ticket) {
        setError(errorText(problem));
        setBusy(false);
      }
    }
  }

  useEffect(() => {
    if (pending === undefined || pending !== serial.current || end === undefined) return;
    const ticket = ++serial.current;
    async function requestPreview(stop: number) {
      try {
        const rev = snapshotRev(project);
        const selected = tokensOf(project.lines).filter(token => token.start >= start && token.end <= stop
          && token.index >= Math.min(selection.anchor, selection.focus) && token.index <= Math.max(selection.anchor, selection.focus));
        if (rev === undefined || !editor.isDiagnosticCurrent() || selected.length !== initial.length
          || selected.some((token, i) => token.start !== initial[i].start || token.end !== initial[i].end)) {
          throw new Error(t("idea07.stale"));
        }
        const request = { rev, recognition_generation: recognitionGeneration(project), start, end: stop, engine, lang };
        const { job_id } = await listenApi.rangePreview(pid, request);
        if (serial.current !== ticket) return;
        const answer = await followJob(job_id, "analyze");
        if (serial.current !== ticket) return;
        const conflict = validConflict(answer, pid, request) ? answer : undefined;
        const candidate = conflict ? conflict.candidate : answer;
        if (!validPreview(candidate, pid, request)) throw new Error(t("idea07.invalid"));
        // A completed job can arrive after another recognition, before the editor has reloaded.
        const changed = await listenApi.checkRangeBase(pid, rev, project, conflict?.current_rev);
        if (serial.current !== ticket) return;
        const latest = current.current.project;
        if (!latest || !sameRecording(project, latest)
          || (conflict && !changed) || (changed && !sameRecording(project, changed))) throw new Error(t("idea07.invalid"));
        setReview({ pid, base: project, request, rows: compareTerms(project, selected, hidden, candidate), readOnly: !!changed });
        setChoices(new Set());
        setRemote(changed || undefined);
        setInvalidated(!editor.isDiagnosticCurrent());
      } catch (problem) {
        if (serial.current === ticket) setError(errorText(problem));
      } finally {
        if (serial.current === ticket) {
          setPending(undefined);
          setBusy(false);
        }
      }
    }
    void requestPreview(end);
  }, [pending, editor, project, pid, engine, lang, start, end, selection, initial, hidden, t]);

  async function apply() {
    if (!review || review.readOnly || review.pid !== pid || busy || stale || !choices.size) return;
    const { base, request, rows } = review;
    const ticket = ++serial.current;
    const fresh = () => current.current.project === base && current.current.isDiagnosticCurrent()
      && snapshotRev(base) === request.rev && recognitionGeneration(base) === request.recognition_generation;
    if (!fresh()) return setInvalidated(true);
    setBusy(true);
    setError("");
    try {
      const changed = await listenApi.checkRangeBase(pid, request.rev, base);
      if (ticket !== serial.current) return;
      if (changed && !sameRecording(base, changed)) {
        setReview(undefined);
        setInvalidated(false);
        throw new Error(t("idea07.invalid"));
      }
      if (changed || !fresh()) {
        setInvalidated(true);
        if (changed) {
          setRemote(changed);
          if (fresh()) editor.reload();
        }
        return;
      }
      committing.current = true;
      editor.edit(draft => ({ ...draft, lines: applyTerms(draft.lines, rows, choices) }));
      await editor.flushStrict();
      if (ticket === serial.current) onApplied();
    } catch (problem) {
      if (ticket === serial.current) {
        if (committing.current) setInvalidated(true);
        setError(errorText(problem));
      }
    } finally {
      committing.current = false;
      if (ticket === serial.current) setBusy(false);
    }
  }

  const number = new Intl.NumberFormat(i18n.language, { maximumFractionDigits: 3 });
  const button = "rounded-lg border border-[var(--color-border)] px-3 py-1.5 hover:border-[var(--color-accent)] disabled:opacity-40";
  const intersects = (line: ListenProject["lines"][number]) => end !== undefined && line.end > start && line.start < end;
  return (
    <dialog ref={panel} aria-labelledby="compare-title" onCancel={event => { event.preventDefault(); onClose(); }}
      className="m-auto w-[min(94vw,850px)] max-h-[90dvh] overflow-auto glass-panel rounded-xl p-4 text-[13px] text-[var(--color-text)] backdrop:bg-[var(--scrim)]">
      <div className="flex items-center justify-between gap-2">
        <h2 id="compare-title" className="font-semibold">{t("idea07.title")}</h2>
        <button aria-label={t("a11y.close")} onClick={onClose}><X size={16} /></button>
      </div>
      <form className="flex flex-wrap items-end gap-2 my-3" onSubmit={event => { event.preventDefault(); void run(); }}>
        <label>{t("idea07.engine")}
          <select className="block bg-[var(--color-surface-2)] p-2" disabled={busy} value={engine}
            onChange={event => setEngine(event.target.value as RangeRequest["engine"])}>
            {localEngines.map(value => <option key={value}>{value}</option>)}
          </select>
        </label>
        <label>{t("idea07.language")}
          <input className="block w-24 bg-[var(--color-surface-2)] p-2" required pattern="auto|[a-z]{2,3}" value={lang}
            disabled={busy} onChange={event => setLang(event.target.value.toLowerCase())} />
        </label>
        <button className={button} disabled={busy || !!editor.conflict || end === undefined || end <= start || end > project.duration}>
          {busy ? t("idea07.wait") : t("idea07.run")}
        </button>
      </form>
      {(error || stale || editor.error) && <p ref={alert} role="alert" tabIndex={-1} className="text-[var(--color-warn)] break-words">
        {error || editor.error} {stale && t("idea07.stale")}
      </p>}
      {stale && <section className="break-words">
        <strong>{t("idea07.current")}</strong>
        {(remote || project).lines.filter(intersects).map(line => <p key={line.id}>{line.text}</p>)}
      </section>}
      {review && <>
        <p>{t("idea07.hint")}</p>
        <p className="text-[var(--color-muted)]">{t("uxreference.intervals")}</p>
        {review.base.lines.filter(line => line.hidden && intersects(line)).map(line =>
          <p key={line.id} className="break-words">{t("listen.hiddenByYou")} {line.text}</p>)}
        <div className="grid grid-cols-2 gap-2 my-2 font-semibold">
          <span>{t("idea07.original")}</span><span>{t("idea07.repeat")} {review.request.engine} · {review.request.lang}</span>
        </div>
        {review.rows.map(({ original, repeat, changed, blocked, speakerChange }, index) => {
          const interval = (terms: Difference["original"]) => terms.length > 0 &&
            <span className="block tabnum text-[var(--color-muted)]">{number.format(terms[0].start)} – {number.format(terms[terms.length - 1].end)}</span>;
          const manual = original.some(term => editedLines.has(review.base.lines[term.line].id)
            || review.base.fixes.some(fix => fix.say === term.text));
          return <label key={index} className="block border-t border-[var(--color-border)] py-2 break-words">
            <span className="text-[var(--color-muted)]">
              {original[0]?.speaker} {speakerChange && t("idea07.speaker")} {manual && t("idea07.manual")}
              {original.some(term => term.cut) && t("listen.cut")} {original.some(term => term.hidden) && t("listen.hiddenByYou")}
              {[...original, ...repeat].some(term => term.approx) && t("listen.approx")}
              {blocked && t("idea07.protected")}
            </span>
            <span className="grid grid-cols-2 gap-2">
              <span>{interval(original)}{phrase(original)}</span>
              <span className={changed ? "font-semibold" : ""}>
                {interval(repeat)}
                {changed && !blocked && <input type="checkbox" className="mr-2" disabled={busy || stale} checked={choices.has(index)}
                  onChange={event => {
                    const next = new Set(choices);
                    if (event.target.checked) next.add(index); else next.delete(index);
                    setChoices(next);
                  }} />}
                {repeat.length ? phrase(repeat) : t("idea07.omitted")}
              </span>
            </span>
          </label>;
        })}
      </>}
      <div className="flex flex-wrap gap-2 py-2">
        <button className={button} onClick={onClose}>{t("idea07.keep")}</button>
        {review && <button className={button} onClick={() => void apply()} disabled={!choices.size || busy || stale || !!editor.conflict}>
          {t("idea07.apply", { n: number.format(choices.size) })}
        </button>}
      </div>
    </dialog>
  );
}
