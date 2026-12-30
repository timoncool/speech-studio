import { useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { byPerson, PERSON_ONLY } from "../../lib/person";
import { checkedReview, excerpt, recheckBody, type LineDriver, type Review } from "../../lib/performance/lineEditor";
import type { ConfirmedLine } from "../../lib/performance/transport";

const button = "rounded-md border border-[var(--color-border)] px-2 py-1 hover:border-[var(--color-accent)] disabled:opacity-40";

export default function LineReviewEditor({ driver, lang }: { driver: LineDriver; lang: string }) {
  const { t, i18n } = useTranslation();
  const [entry, setEntry] = useState<{ driver: LineDriver; sample?: ConfirmedLine }>();
  const [open, setOpen] = useState(false);
  const [reading, setReading] = useState(false);
  const [language, setLanguage] = useState(false);
  const [review, setReview] = useState<Review>();
  const [draft, setDraft] = useState("");
  const [selected, setSelected] = useState<number | null>(null);
  const [focus, setFocus] = useState<number | null>(null);
  const [pause, setPause] = useState<number | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const player = useRef<HTMLAudioElement>(null);
  const url = useRef<string | undefined>(undefined);
  const sequence = useRef(0);

  function stop() {
    if (!url.current) return;
    player.current?.pause();
    URL.revokeObjectURL(url.current);
    url.current = undefined;
  }

  useLayoutEffect(() => {
    const id = ++sequence.current;
    driver.capture.openLine().then(sample => {
      if (sequence.current === id && driver.current()) setEntry({ driver, sample });
    }, () => {
      if (sequence.current === id) setEntry({ driver });
    });
    return () => { sequence.current++; stop(); };
  }, [driver]);

  if (entry?.driver !== driver || !driver.current()) return null;
  const sample = entry.sample;
  if (!sample) return <p role="alert">{t("sample.denied")}</p>;
  if (!open) return <button className={button} type="button" data-line="open" onClick={() => setOpen(true)}>
    {t("lineReview.title")}
  </button>;

  const changed = review && draft !== review.transcript;
  const group = review && selected !== null ? review.groups[selected] : undefined;
  const next = review && selected !== null ? review.groups[selected + 1] : undefined;

  function clear() {
    stop();
    setSelected(null);
    setFocus(null);
    setPause(null);
  }

  async function run(listen: boolean, source: ConfirmedLine) {
    if (busy || !driver.current() || !reading || !language) return;
    const id = ++sequence.current;
    const current = () => id === sequence.current && driver.current();
    setBusy(true);
    setError("");
    stop();
    let replaced = false;
    try {
      if (lang !== driver.sampleLang || (lang !== "ru" && lang !== "zh")) throw Error("line_mismatch");
      if (listen) {
        if (!review || !group || changed) throw Error("invalid_frames");
        const audio = await driver.request("listen", {
          request_id: crypto.randomUUID(), review_id: review.review_id, frames: [...group.frames],
        });
        if (!current()) return;
        if (!(audio instanceof Blob) || audio.type !== "audio/wav" || !audio.size || !player.current) throw Error("invalid_frames");
        url.current = URL.createObjectURL(audio);
        player.current.src = url.current;
        await player.current.play();
        return;
      }
      const body = review ? recheckBody(driver.text, review, focus, pause, draft) : {
        request_id: crypto.randomUUID(), sample_id: source.sample_id, rev: source.rev, reading: source.reading,
        language: lang, pronunciation_confirmed: true,
      };
      const raw = await driver.request(review ? "recheck" : "analyze", body);
      if (!current()) return;
      replaced = true;
      const result = await checkedReview(driver, source, lang, raw, "anchors" in body ? body.anchors : [],
        review, changed ? draft : undefined);
      if (!current()) return;
      clear();
      setReview(result);
      setDraft(result.transcript);
    } catch (problem) {
      if (!current()) return;
      const code = problem instanceof Error ? problem.message : typeof problem === "string" ? problem : "";
      stop();
      const stale = ["request_conflict", "project_changed", "stale_source", "acting_forbidden", "acting_window_only"].includes(code);
      if (stale || replaced) {
        clear();
        setReview(undefined);
        setReading(false);
        setLanguage(false);
      }
      setError(stale ? t("speech.changedElsewhere") : listen ? t("lineReview.listenFailed")
        : code === "source_pause_unverified" ? t("lineReview.pauseFailed")
        : code === "line_mismatch" ? t("lineReview.mismatch") : code === "invalid_frames" ? t("sample.invalid")
        : code === "missing_voice" ? t("lineReview.voice") : code === "line_asr_failed" || code === "line_asr_missing"
          ? t("lineReview.asr") : t("sample.failed"));
    } finally {
      if (current()) setBusy(false);
    }
  }

  return <section data-mcp-secret="" className="space-y-2 rounded-lg border border-[var(--color-border)] p-3 text-sm wrap-anywhere">
    <h3 className="font-semibold">{t("lineReview.title")}</h3>
    <p className="whitespace-pre-wrap">{driver.text}</p>
    <fieldset disabled={busy} className="space-y-2">
      <label className="block"><input {...PERSON_ONLY} type="checkbox" data-line="reading" checked={reading}
        onChange={event => { if (byPerson(event)) setReading(event.target.checked); }} /> {t("lineReview.reading")}</label>
      <label className="block"><input {...PERSON_ONLY} type="checkbox" data-line="language" checked={language}
        onChange={event => { if (byPerson(event)) setLanguage(event.target.checked); }} /> {t("lineReview.language", { lang })}</label>
      {review && <>
        <p className="whitespace-pre-wrap">{t("lineReview.heard", { text: review.transcript })}</p>
        {review.canEditTranscript && <label className="block">{t("lineReview.format")}
          <textarea className="block w-full border rounded p-1" data-line="draft" value={draft}
            onChange={event => { clear(); setDraft(event.target.value); }} />
        </label>}
        <div className="flex flex-wrap gap-2">
          {review.groups.map((item, index) => <button type="button" key={index} className={button + " aria-pressed:border-[var(--color-accent)]"}
            data-line="group" aria-pressed={selected === index} disabled={!!changed}
            onClick={() => { stop(); setSelected(index); setError(""); }}>
            {t("lineReview.group", { word: excerpt(driver.text, item.source), heard: excerpt(review.transcript, item.transcript),
              from: item.frames[0].toLocaleString(i18n.language), to: item.frames[1].toLocaleString(i18n.language) })}
            {focus === index && <span className="block text-xs">{t("lineReview.focus")}</span>}
            {pause === index && <span className="block text-xs">{t("lineReview.pause")}</span>}
          </button>)}
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <button type="button" {...PERSON_ONLY} className={button} data-line="listen" disabled={!group || !reading || !language}
            onClick={event => { if (byPerson(event)) void run(true, sample); }}>{t("lineReview.listen")}</button>
          <label><input type="checkbox" data-line="focus" disabled={!group} checked={focus !== null && selected === focus}
            onChange={event => setFocus(event.target.checked ? selected : null)} /> {t("lineReview.focus")}</label>
          <label><input type="checkbox" data-line="pause" disabled={!group || !next || group.frames[1] >= next.frames[0]}
            checked={pause !== null && pause === selected} onChange={event => setPause(event.target.checked ? selected : null)} />
            {t("lineReview.pause")}</label>
        </div>
      </>}
      <button type="button" {...PERSON_ONLY} className={button} data-line="check" disabled={!language || !reading}
        onClick={event => { if (byPerson(event)) void run(false, sample); }}>
        {review ? t("lineReview.recheck") : t("lineReview.analyze")}
      </button>
    </fieldset>
    <audio ref={player} onEnded={stop} />
    {busy && <p role="status">{t("sample.pending")}</p>}
    {error && <p role="alert">{error}</p>}
    <button type="button" className={button} onClick={() => {
      sequence.current++;
      clear();
      setBusy(false);
      setReview(undefined);
      setReading(false);
      setLanguage(false);
      setError("");
      setOpen(false);
    }}>{t("a11y.close")}</button>
  </section>;
}
