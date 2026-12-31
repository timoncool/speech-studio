import { useId, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { byPerson, PERSON_ONLY } from "../../lib/person";
import FieldDictation from "../FieldDictation";
import { checkedReview, excerpt, recheckBody, type LineDriver, type Review } from "../../lib/performance/lineEditor";
import type { ConfirmedLine } from "../../lib/performance/transport";
import PrivateLineAudition from "./PrivateLineAudition";
import RhythmProposals from "./RhythmProposals";
import VoiceConversionUnavailable from "./VoiceConversionUnavailable";

const button = "rounded-md border border-[var(--color-border)] px-2 py-1 hover:border-[var(--color-accent)] disabled:opacity-40";

export default function LineReviewEditor({ driver, lang }: { driver: LineDriver; lang: string }) {
  return driver.current() ? <LineSession key={JSON.stringify([driver.key, lang])} driver={driver} lang={lang} /> : null;
}

function LineSession({ driver, lang }: { driver: LineDriver; lang: string }) {
  const { t } = useTranslation();
  const [entry, setEntry] = useState<{ driver: LineDriver; sample?: ConfirmedLine }>();
  const [open, setOpen] = useState<LineDriver>();

  useLayoutEffect(() => {
    let active = true;
    const unsubscribe = driver.onInvalidate?.(() => {
      active = false;
      setEntry(undefined);
      setOpen(undefined);
    });
    driver.capture.openLine().then(sample => {
      if (active && driver.current()) setEntry({ driver, sample });
    }, () => {
      if (active && driver.current()) setEntry({ driver });
    });
    return () => { active = false; unsubscribe?.(); };
  }, [driver]);

  if (entry?.driver !== driver || !driver.current()) return null;
  if (!entry.sample) return <p role="alert">{t("sample.denied")}</p>;
  const reopen = driver.linePrivateAuditionEnabled && entry.sample.storage === "project";
  if (open !== driver) return <button className={button} type="button" data-line="open" onClick={() => setOpen(driver)}>
    {reopen ? t("fk046.reopen") : t("lineReview.title")}
  </button>;
  return <OpenReview driver={driver} lang={lang} sample={entry.sample} reopen={!!reopen} close={() => setOpen(undefined)} />;
}

function OpenReview({ driver, lang, sample, reopen, close }: {
  driver: LineDriver; lang: string; sample: ConfirmedLine; reopen: boolean; close(): void;
}) {
  const { t, i18n } = useTranslation();
  const [reading, setReading] = useState(false);
  const [language, setLanguage] = useState(false);
  const [review, setReview] = useState<Review>();
  const [draft, setDraft] = useState("");
  const [selected, setSelected] = useState<number | null>(null);
  const [focus, setFocus] = useState<number | null>(null);
  const [pause, setPause] = useState<number | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [consent, setConsent] = useState(false);
  const timeout = useRef<number | undefined>(undefined);
  const draftArea = useRef<HTMLTextAreaElement>(null);
  const draftId = useId();
  const player = useRef<HTMLAudioElement>(null);
  const url = useRef<string | undefined>(undefined);
  const sequence = useRef(0);

  function stop() {
    window.clearTimeout(timeout.current);
    if (!url.current) return;
    player.current?.pause();
    player.current?.removeAttribute("src");
    URL.revokeObjectURL(url.current);
    url.current = undefined;
  }

  useLayoutEffect(() => {
    function invalidate() {
      sequence.current++;
      stop();
    }
    const unsubscribe = driver.onInvalidate?.(invalidate);
    return () => { unsubscribe?.(); invalidate(); };
  }, [driver]);

  const changed = review && draft !== review.transcript;
  const group = review && selected !== null ? review.groups[selected] : undefined;
  const next = review && selected !== null ? review.groups[selected + 1] : undefined;

  function clear() {
    stop();
    setConsent(false);
    setSelected(null);
    setFocus(null);
    setPause(null);
  }

  async function run(action: "listen" | "check" | "retain", source: ConfirmedLine) {
    if (busy || !driver.current() || !reading || !language) return;
    const id = ++sequence.current;
    const current = () => id === sequence.current && driver.current();
    setBusy(true);
    setError("");
    stop();
    const listen = action === "listen";
    setConsent(false);
    let replaced = false;
    try {
      if (lang !== driver.sampleLang || (lang !== "ru" && lang !== "zh")) throw Error("line_mismatch");
      if (action === "retain") {
        if (!consent || !review || changed || source.storage !== "session" || focus !== null || pause !== null)
          throw Error("line_mismatch");
        await driver.request("retain", {
          request_id: crypto.randomUUID(), review_id: review.review_id, sample_id: source.sample_id,
          storage: "project", consent: true, reading: review.context.selected, transcript: review.transcript,
          units: review.units, pronunciation_confirmed: true,
        });
        return;
      }
      if (listen) {
        if (!review || !group || changed) throw Error("invalid_frames");
        const audio = await driver.request("listen", {
          request_id: crypto.randomUUID(), review_id: review.review_id, frames: [...group.frames],
        });
        if (!current()) return;
        if (!(audio instanceof Blob) || audio.type !== "audio/wav" || !audio.size || !player.current) throw Error("invalid_frames");
        url.current = URL.createObjectURL(audio);
        player.current.src = url.current;
        timeout.current = window.setTimeout(stop, 120_000);
        await player.current.play();
        return;
      }
      const body = review ? recheckBody(driver.text, review, focus, pause, draft) : {
        request_id: crypto.randomUUID(), sample_id: source.sample_id, rev: source.rev, reading: source.reading,
        language: lang, pronunciation_confirmed: true,
      };
      const raw = await driver.request(review ? "recheck" : reopen ? "reopen" : "analyze", body);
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
        onChange={event => { if (byPerson(event)) { clear(); setReading(event.target.checked); } }} /> {t("lineReview.reading")}</label>
      <label className="block"><input {...PERSON_ONLY} type="checkbox" data-line="language" checked={language}
        onChange={event => { if (byPerson(event)) { clear(); setLanguage(event.target.checked); } }} /> {t("lineReview.language", { lang })}</label>
      {review && <>
        <p className="whitespace-pre-wrap">{t("lineReview.heard", { text: review.transcript })}</p>
        {review.canEditTranscript && <div className="space-y-1"><label className="block" htmlFor={draftId}>{t("lineReview.format")}</label>
          <div className="dictation-field">
          <textarea ref={draftArea} id={draftId} className="block w-full border rounded p-1" data-line="draft"
            data-mcp-secret="" data-dictation-prose="" value={draft}
            onChange={event => { clear(); setDraft(event.target.value); }} />
          <FieldDictation inset area={draftArea} value={draft} onChange={value => { clear(); setDraft(value); }}
            targetKey={JSON.stringify([driver.key, driver.text, sample.sample_id, sample.rev, review.review_id])}
            mcpRedactedSample privateProse lang={lang} disabled={busy || !review.canEditTranscript} />
          </div>
        </div>}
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
            onClick={event => { if (byPerson(event)) void run("listen", sample); }}>{t("lineReview.listen")}</button>
          <label><input type="checkbox" data-line="focus" disabled={!group} checked={focus !== null && selected === focus}
            onChange={event => { stop(); setConsent(false); setFocus(event.target.checked ? selected : null); }} /> {t("lineReview.focus")}</label>
          <label><input type="checkbox" data-line="pause" disabled={!group || !next || group.frames[1] >= next.frames[0]}
            checked={pause !== null && pause === selected} onChange={event => { stop(); setConsent(false); setPause(event.target.checked ? selected : null); }} />
            {t("lineReview.pause")}</label>
        </div>
      </>}
      <button type="button" {...PERSON_ONLY} className={button} data-line="check" disabled={!language || !reading}
        onClick={event => { if (byPerson(event)) void run("check", sample); }}>
        {review ? t("lineReview.recheck") : reopen ? t("fk046.reopen") : t("lineReview.analyze")}
      </button>
      {review && reading && language && !busy && !changed && !consent && focus === null && pause === null &&
        review.anchors.length === 1 && <RhythmProposals key={JSON.stringify([review.review_id, selected])} driver={driver} review={review} />}
      {driver.linePrivateAuditionEnabled && review && reading && language && !busy && !changed && focus === null && pause === null && <>
        {!consent && <PrivateLineAudition key={review.review_id} driver={driver} review={review} project={reopen} />}
        {!reopen && <div className="space-y-1 border-t pt-2">
          <label className="block"><input {...PERSON_ONLY} type="checkbox" data-line="consent" checked={consent}
            onChange={event => { if (byPerson(event)) { stop(); setConsent(event.target.checked); } }} /> {t("fk046.consent")}</label>
          <button type="button" {...PERSON_ONLY} className={button} data-line="retain" disabled={!consent}
            onClick={event => { if (byPerson(event)) void run("retain", sample); }}>{t("fk046.retain")}</button>
        </div>}
        <VoiceConversionUnavailable />
      </>}
    </fieldset>
    <audio ref={player} onEnded={stop} />
    {busy && <p role="status">{t("sample.pending")}</p>}
    {error && <p role="alert">{error}</p>}
    <button type="button" className={button} onClick={() => {
      sequence.current++;
      stop();
      close();
    }}>{t("a11y.close")}</button>
  </section>;
}
