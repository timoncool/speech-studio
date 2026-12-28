import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { TransferReference, VoiceEntry } from "../../lib/api";
import { comparisonClip } from "../../lib/voiceTransfer";
import { errorText } from "../../lib/voices";

type Props = {
  source: VoiceEntry;
  lang: string;
  field: string;
  secondary: string;
  onReady: (audio: Blob) => void;
};

export default function TransferDialog({ source, lang, field, secondary, onReady }: Props) {
  const { t } = useTranslation();
  const [kind, setKind] = useState<TransferReference["source"]>("current");
  const [start, setStart] = useState("0");
  const [end, setEnd] = useState("");
  const [draft, setDraft] = useState<string>();
  const [clip, setClip] = useState<{ reference: TransferReference; audio: Blob }>();
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const pending = useRef<AbortController | null>(null);
  useEffect(() => () => pending.current?.abort(), []);

  function invalidate() {
    pending.current?.abort();
    setLoading(false);
    setClip(undefined);
    setError("");
    setDraft(undefined);
  }

  async function prepare() {
    const controller = new AbortController();
    pending.current = controller;
    setLoading(true);
    setError("");
    try {
      const result = await comparisonClip({
        name: source.name, source: kind, lang, draft,
        span: { start: Number(start), end: Number(end) },
      }, controller.signal);
      if (controller.signal.aborted) return;
      setClip(result);
      setDraft(result.reference.draft ?? "");
    } catch (e) {
      if (!controller.signal.aborted) setError(errorText(e));
    } finally {
      if (!controller.signal.aborted) setLoading(false);
    }
  }

  const valid = start !== "" && Number.isSafeInteger(Number(start)) && Number(start) >= 0 &&
    Number.isSafeInteger(Number(end)) && Number(end) > Number(start);
  return (
    <section className="space-y-2 text-[12px]">
      <p>{t("clipCompare.scope")}</p>
      <select aria-label={t("clipCompare.source")} className={field} value={kind}
        onChange={e => { invalidate(); setKind(e.target.value as TransferReference["source"]); }}>
        <option value="current">{t("clipCompare.current")}</option>
        {source.original && <option value="original">{t("clipCompare.original")}</option>}
      </select>
      <div className="flex gap-2">
        <label>{t("clipCompare.start")}
          <input type="number" min={0} className={field} value={start} onChange={e => { invalidate(); setStart(e.target.value); }} />
        </label>
        <label>{t("clipCompare.end")}
          <input type="number" min={1} className={field} value={end} onChange={e => { invalidate(); setEnd(e.target.value); }} />
        </label>
      </div>
      <label className="block">{t("clipCompare.draft")}
        <textarea className={field} value={draft ?? ""} onChange={e => { invalidate(); setDraft(e.target.value); }} />
      </label>
      <button type="button" className={secondary} disabled={!valid || loading} onClick={() => void prepare()}>
        {t(loading ? "voices.transferWorking" : "clipCompare.prepare")}
      </button>
      {error && <p role="alert">{error}</p>}
      {clip && <>
        <p>{t("clipCompare.modes")}</p>
        {clip.reference.modes.map(({ engine, mode }) =>
          <div key={engine + mode}>{engine} · {t(mode === "timbre" ? "clipCompare.timbre" : "clipCompare.refText")}</div>)}
        {!clip.reference.modes.length && <p>{t("clipCompare.none")}</p>}
        <button type="button" disabled={loading} className={secondary} onClick={() => onReady(clip.audio)}>
          {t("clipCompare.use")}
        </button>
      </>}
    </section>
  );
}
