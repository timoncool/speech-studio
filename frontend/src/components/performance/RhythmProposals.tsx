import { useContext, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ActingContext } from "../../lib/performance/editor";
import { proposeRhythm, type LineDriver, type Review, type RhythmClass } from "../../lib/performance/lineEditor";
import type { CaptureDriver } from "../../lib/performance/transport";
import { byPerson, PERSON_ONLY } from "../../lib/person";
import { textWords } from "../../lib/readAlong";
import { cues } from "../../lib/prosody";
import { charOffset } from "../../lib/speech";

type Props = { driver: LineDriver; review: Review };
const button = "rounded-md border border-[var(--color-border)] px-2 py-1 disabled:opacity-40";

export default function RhythmProposals({ driver, review }: Props) {
  const { t } = useTranslation();
  const editor = useContext(ActingContext);
  const [bid, setBid] = useState("");
  if (!editor || editor.pid !== driver.capture.pid || editor.revision !== driver.capture.revision
    || editor.scopes.get(driver.capture.bid)?.capture !== driver.capture || !driver.current()) return null;
  const targets: CaptureDriver[] = [];
  for (const [id, { capture }] of editor.scopes) {
    if (capture?.bid === id && id !== driver.capture.bid && capture.pid === editor.pid
      && capture.revision === editor.revision && capture.lineAllowed && capture.lineText
      && capture.approvedReading && capture.approvedReading.digest !== review.context.selected.digest)
      targets.push(capture);
  }
  const target = targets.find(item => item.bid === bid);
  return <fieldset className="space-y-2 border-t pt-2">
    <legend className="font-semibold">{t("fk047.title")}</legend>
    <p>{t("fk047.natural")}</p>
    <p>{t("fk047.exact")}</p>
    {targets.length ? <select className="w-full" aria-label={t("fk047.target")} value={target?.bid ?? ""}
      onChange={event => setBid(event.target.value)}>
      <option value="">{t("fk047.target")}</option>
      {targets.map(item => <option key={item.bid} value={item.bid}>{item.lineText}</option>)}
    </select> : <p role="status">{t("fk047.none")}</p>}
    {target?.lineText && <Boundary key={JSON.stringify([editor.revision, review.review_id, review.anchors,
      driver.key, driver.text, target.bid, target.approvedReading, target.lineText])}
      target={target} text={target.lineText} driver={driver} review={review} />}
  </fieldset>;
}

function Boundary({ driver, review, target, text }: Props & { target: CaptureDriver; text: string }) {
  const { t } = useTranslation();
  const [after, setAfter] = useState<number>();
  const words = textWords(text);
  if (words.length < 2) return <p role="status">{t("fk047.none")}</p>;
  const next = words[words.findIndex(([, end]) => end === after) + 1];
  const gap = after !== undefined && next ? text.slice(after, next[0]) : "";
  const pauses = cues(gap).filter(cue => cue.kind === "pause");
  return <>
    <label className="block">{t("fk047.boundary")}
      <select className="w-full" value={after ?? ""} onChange={event => setAfter(Number(event.target.value))}>
        <option disabled value="">{t("fk047.boundary")}</option>
        {words.slice(0, -1).map(([, end]) => <option key={end} value={end}>
          {t("fk047.split", { left: text.slice(0, end), right: text.slice(end) })}
        </option>)}
      </select>
    </label>
    {after !== undefined && <>
      <div role="status" className="rounded border p-2">
        {pauses.length ? pauses.map(cue => {
          const tag = gap.slice(cue.from, cue.to);
          return <p key={cue.from}><strong>{/\d/.test(tag) ? t("fk047.duration") : t("fk047.mark")}</strong> <code>{tag}</code></p>;
        }) : t("fk047.unmarked")}
      </div>
      <Proposal key={after} driver={driver} review={review} target={target} after={charOffset(text, after)} />
    </>}
  </>;
}

function Proposal({ driver, review, target, after }: Props & { target: CaptureDriver; after: number }) {
  const { t } = useTranslation();
  const [result, setResult] = useState<RhythmClass | "pending" | "none" | "unverified" | "failed">();
  const generation = useRef(0);
  useLayoutEffect(() => () => { generation.current++; }, [driver, target, review]);

  async function check() {
    const id = ++generation.current;
    setResult("pending");
    try {
      const value = await proposeRhythm(driver, review, target, after);
      if (generation.current === id && driver.current()) setResult(value);
    } catch (error) {
      if (generation.current !== id || !driver.current()) return;
      const code = error instanceof Error ? error.message : error;
      setResult(code === "source_pause_unverified" ? "unverified" : code === "line_mismatch" ? "none" : "failed");
    }
  }

  return <>
    <button type="button" className={button} {...PERSON_ONLY} disabled={result === "pending"}
      onClick={event => { if (byPerson(event)) void check(); }}>{t("fk047.check")}</button>
    <p role="status">{result === "pending" ? t("sample.pending") : result === "none" ? t("fk047.none")
      : result === "unverified" ? t("lineReview.pauseFailed") : result === "failed" ? t("fk047.failed")
      : result && <strong>{t(`fk047.${result}`)}</strong>}</p>
  </>;
}
