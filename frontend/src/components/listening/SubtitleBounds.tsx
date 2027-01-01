import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { X } from "lucide-react";
import { isObsoleteSnapshot, recognitionGeneration, snapshotRev } from "../../lib/api";
import { listenApi } from "../../lib/listen";
import { useEscapeLayer } from "../../lib/escape";
import { errorText } from "../../lib/voices";
import type { useListenProject } from "../../lib/useSpeechProject";
import { decisions, exportSubtitles, parseSubtitles, type Decision, type SubtitleFile } from "../../lib/subtitleBounds";

type Editor = ReturnType<typeof useListenProject>;
type Props = { pid: string; editor: Editor; onClose: () => void };
type OpenFile = SubtitleFile & { name: string };

export default function SubtitleBounds(props: Props) {
  return <BoundsDialog key={props.pid} {...props} />;
}

function BoundsDialog({ pid, editor, onClose }: Props) {
  const { t, i18n } = useTranslation();
  useEscapeLayer(onClose);
  const dialog = useRef<HTMLDialogElement>(null);
  const picker = useRef<HTMLInputElement>(null);
  const audio = useRef<HTMLAudioElement>(null);
  const serial = useRef(0);
  const [selection, setSelection] = useState<Pick<File, "name" | "size">>();
  const [file, setFile] = useState<OpenFile>();
  const [busy, setBusy] = useState(false);
  const [pending, setPending] = useState<{ ticket: number; source: string; created: number; generation: number }>();
  const [rows, setRows] = useState<Decision[]>();
  const [choices, setChoices] = useState<Map<number, boolean>>(new Map());
  const [error, setError] = useState("");
  const [stop, setStop] = useState<number>();
  const current = useRef(editor);
  const valid = useRef<(() => boolean) | null>(null);
  const alert = useRef<HTMLParagraphElement>(null);

  useLayoutEffect(() => {
    const panel = dialog.current!;
    const previous = document.activeElement;
    const player = audio.current!;
    panel.showModal();
    picker.current!.focus();
    return () => {
      serial.current++;
      player.pause();
      panel.close();
      if (previous instanceof HTMLElement) previous.focus();
    };
  }, []);

  function reset() {
    serial.current++;
    valid.current = null;
    audio.current?.pause();
    setPending(undefined);
    setRows(undefined);
    setChoices(new Map());
    setBusy(false);
    setError("");
  }

  useLayoutEffect(() => {
    current.current = editor;
    function invalidate() {
      if (valid.current && !valid.current()) {
        reset();
        setError(t("idea08.stale"));
      }
    }
    invalidate();
    return editor.diagnosticActivity.subscribe(invalidate);
  }, [editor, t]);

  useEffect(() => { if (error) alert.current?.focus(); }, [error]);

  async function open(input: File) {
    reset();
    setSelection({ name: input.name, size: input.size });
    setFile(undefined);
    const ticket = serial.current;
    try {
      const bytes = new Uint8Array(await input.arrayBuffer());
      if (ticket === serial.current) setFile({ ...parseSubtitles(input.name, bytes), name: input.name });
    } catch (problem) {
      if (ticket === serial.current) setError(errorText(problem));
    }
  }

  async function analyze() {
    reset();
    const ticket = serial.current;
    setBusy(true);
    try {
      const project = editor.project;
      if (!project || editor.conflict || editor.error || isObsoleteSnapshot(project)) throw new Error(t("idea08.stale"));
      const request = { ticket, source: project.source, created: project.created, generation: recognitionGeneration(project) };
      await editor.flushStrict();
      // The save publishes a new signed object; wait for React to commit that view.
      if (ticket === serial.current) setPending(request);
    } catch (problem) {
      if (ticket === serial.current) {
        setError(errorText(problem));
        setBusy(false);
      }
    }
  }

  useEffect(() => {
    if (!pending || pending.ticket !== serial.current || !file || valid.current) return;
    const { ticket, source, created, generation } = pending;
    const project = editor.project;
    async function request(document: OpenFile) {
      try {
        const rev = snapshotRev(project);
        if (!project || rev === undefined || !Number.isSafeInteger(rev) || rev < 0) throw new Error(t("idea08.stale"));
        const fresh = () => serial.current === ticket && current.current.project === project && project.created === created
          && !current.current.error && !current.current.conflict && current.current.isDiagnosticCurrent()
          && !isObsoleteSnapshot(project) && snapshotRev(project) === rev && project.source === source
          && recognitionGeneration(project) === generation;
        if (!fresh()) throw new Error(t("idea08.stale"));
        valid.current = fresh;
        const revision = { rev, recognition_generation: recognitionGeneration(project) };
        const answer = await listenApi.cueBounds(pid, revision, document.entries.map(entry => entry.cue));
        if (!fresh()) throw new Error(t("idea08.stale"));
        setRows(decisions(document, revision, answer, project.duration));
      } catch (problem) {
        if (serial.current === ticket) {
          valid.current = null;
          setError(errorText(problem));
        }
      } finally {
        if (serial.current === ticket) {
          setBusy(false);
          setPending(undefined);
        }
      }
    }
    void request(file);
  }, [pending, editor, file, pid, t]);

  function check() {
    if (valid.current?.()) return true;
    reset();
    setError(t("idea08.stale"));
    return false;
  }

  function choose(index: number, accepted?: boolean) {
    if (!check()) return;
    const next = new Map(choices);
    if (accepted === undefined) next.delete(index);
    else next.set(index, accepted);
    setChoices(next);
  }

  function play(start: number, end: number) {
    const player = audio.current!;
    if (!check()) return;
    player.pause();
    setStop(end);
    player.currentTime = start;
    const ticket = serial.current;
    void player.play().catch(problem => {
      if (ticket === serial.current) setError(errorText(problem));
    });
  }

  const accepted = new Set([...choices].filter(([, yes]) => yes).map(([index]) => index));
  function download() {
    if (!rows || !file || !check()) return;
    try {
      const link = document.createElement("a");
      link.href = URL.createObjectURL(exportSubtitles(file, rows, accepted));
      link.download = file.name.replace(/(\.[^.]+)$/, ".timed$1");
      link.click();
      window.setTimeout(() => URL.revokeObjectURL(link.href), 30000);
    } catch (problem) { setError(errorText(problem)); }
  }

  const number = new Intl.NumberFormat(i18n.language, { minimumFractionDigits: file?.scale === 100 ? 2 : 3 });
  const range = (start: number, end: number) => number.format(start) + " – " + number.format(end);
  const button = "rounded-lg border border-[var(--color-border)] px-3 py-1.5 hover:border-[var(--color-accent)] disabled:opacity-40 focus-visible:outline-2 focus-visible:outline-[var(--color-accent)]";
  const problem = error || editor.error || (editor.conflict && t("idea08.stale"));
  return (
    <dialog ref={dialog} aria-labelledby="bounds-title" onCancel={event => {
      if (event.target !== event.currentTarget) return;
      event.preventDefault();
      onClose();
    }}
      className="m-auto w-[min(94vw,760px)] max-h-[90dvh] overflow-auto glass-panel rounded-xl p-4 text-[13px] text-[var(--color-text)] backdrop:bg-[var(--scrim)]">
      <div className="flex items-center justify-between gap-2">
        <h2 id="bounds-title" className="font-semibold">{t("r34checksub.title")}</h2>
        <button onClick={onClose} aria-label={t("a11y.close")}><X size={16} /></button>
      </div>
      <div className="flex flex-wrap items-center gap-2 my-3">
        <label className="inline-flex cursor-pointer">
          <input ref={picker} type="file" accept=".srt,.ass" className="peer sr-only"
            aria-describedby="bounds-file" onChange={event => {
            const input = event.currentTarget.files?.[0];
            if (!input) return;
            void open(input);
          }} />
          <span className={button + " peer-focus-visible:outline-2 peer-focus-visible:outline-[var(--color-accent)]"}>
            {selection ? t("r34checksub.replace") : t("r34checksub.choose")}
          </span>
        </label>
        <div id="bounds-file" role="status" className="min-w-0 break-words">
          {t("r34checksub.format")}
          {selection && <p><bdi>{selection.name}</bdi> · {selection.size.toLocaleString(i18n.language, { style: "unit", unit: "byte" })}</p>}
        </div>
      </div>
      {problem && <p ref={alert} tabIndex={-1} role="alert" className="break-words text-[var(--color-warn)]">{problem}</p>}
      <div className="flex flex-wrap items-center gap-2 my-3">
        <button className={button} aria-busy={busy} disabled={!file || busy || !!editor.conflict || !!editor.error} onClick={() => void analyze()}>
          {busy ? t("idea08.wait") : t("idea08.analyze")}
        </button>
        {rows && <>
          <button className={button} disabled={!accepted.size} onClick={download}>{t("idea08.save", { n: accepted.size.toLocaleString(i18n.language) })}</button>
          <button className={button} onClick={() => audio.current?.pause()}>{t("listen.pause")}</button>
        </>}
      </div>
      <audio ref={audio} src={listenApi.audioUrl(pid)} preload="metadata" onTimeUpdate={e => {
        if (stop !== undefined && e.currentTarget.currentTime >= stop) e.currentTarget.pause();
      }} />
      {rows && file && <>
        <p className="mb-2 break-words">{t("uxreference.bounds", { file: file.name })}</p>
        <nav className="flex flex-wrap gap-2" aria-label={t("idea08.review")}>
          {rows.some(row => !row.suggested && row.reason !== "unchanged") && t("idea08.review")}
          {rows.map((row, index) => !row.suggested && row.reason !== "unchanged" &&
            <button key={index} className="underline" onClick={() => dialog.current?.querySelector<HTMLElement>(`#cue-${index}`)?.focus()}>{(index + 1).toLocaleString(i18n.language)}</button>)}
        </nav>
        <ol className="list-decimal pl-6">
          {rows.map(({ reason, suggested }, index) => {
            const { cue } = file.entries[index];
            return <li key={cue.id} tabIndex={-1} id={`cue-${index}`} className="border-t border-[var(--color-border)] py-3 space-y-2 break-words">
              <p>{cue.actor && <strong>{cue.actor} </strong>}{cue.text}</p>
              <p className={suggested || reason === "unchanged" ? "" : "text-[var(--color-warn)]"}>{t(`idea08.${reason}`)}</p>
              {suggested && <p className="tabnum">{range(cue.start, cue.end)} → {range(...suggested)}</p>}
              <div className="flex flex-wrap gap-2 items-center tabnum">
                <button className={button} disabled={reason === "outside_recording"} onClick={() => play(cue.start, cue.end)}>{t("idea08.before")} {range(cue.start, cue.end)}</button>
                {suggested && <button className={button} onClick={() => play(...suggested)}>{t("idea08.after")} {range(...suggested)}</button>}
                {choices.has(index) ? <>
                  <span>{choices.get(index) ? t("idea08.accepted") : t("idea08.skipped")}</span>
                  <button className={button} onClick={() => choose(index)}>{t("speech.undo")}</button>
                </> : <>
                  {suggested && <button className={button} onClick={() => choose(index, true)}>{t("idea08.accept")}</button>}
                  <button className={button} onClick={() => choose(index, false)}>{t("idea08.skip")}</button>
                </>}
              </div>
            </li>;
          })}
        </ol>
      </>}
    </dialog>
  );
}
