import { useId, useLayoutEffect, useRef, useState } from "react";
import type { ClipDraft } from "./transferDraft";
import { useTranslation } from "react-i18next";
import type { TransferReference, VoiceEntry } from "../../lib/api";
import { comparisonClip } from "../../lib/voiceTransfer";
import { errorText } from "../../lib/voices";
import FieldDictation from "../FieldDictation";
import VoiceTransferArticle from "../shell/VoiceTransferArticle";

type Props = {
  source: VoiceEntry;
  lang: string;
  field: string;
  secondary: string;
  fragment: ClipDraft;
  onChange: (value: ClipDraft, audio?: Blob) => void;
  onReady: () => void;
};

export default function TransferDialog({ source, lang, field, secondary, fragment, onChange, onReady }: Props) {
  const { t } = useTranslation();
  const draftId = useId();
  const { kind, start, end, draft, reference } = fragment;
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const pending = useRef<AbortController | null>(null);
  const draftArea = useRef<HTMLTextAreaElement>(null);
  useLayoutEffect(() => () => pending.current?.abort(), []);

  function edit(change: Partial<ClipDraft>) {
    pending.current?.abort();
    pending.current = null;
    setLoading(false);
    setError("");
    onChange({ kind, start, end, draft, ...change });
  }

  async function prepare() {
    if (pending.current) return;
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
      onChange({ kind, start, end, reference: result.reference, draft: result.reference.draft ?? "" }, result.audio);
    } catch (e) {
      if (!controller.signal.aborted) setError(errorText(e));
    } finally {
      if (!controller.signal.aborted) {
        pending.current = null;
        setLoading(false);
      }
    }
  }

  const valid = start !== "" && Number.isSafeInteger(Number(start)) && Number(start) >= 0 &&
    Number.isSafeInteger(Number(end)) && Number(end) > Number(start);
  return (
    <section className="space-y-2 text-[12px]">
      <VoiceTransferArticle />
      <p>{t("clipCompare.scope")}</p>
      <select aria-label={t("clipCompare.source")} className={field} value={kind}
        onChange={e => edit({ kind: e.target.value as TransferReference["source"] })}>
        <option value="current">{t("clipCompare.current")}</option>
        {source.original && <option value="original">{t("clipCompare.original")}</option>}
      </select>
      <div className="flex gap-2">
        <label>{t("clipCompare.start")}
          <input type="number" min={0} className={field} value={start} onChange={e => edit({ start: e.target.value })} />
        </label>
        <label>{t("clipCompare.end")}
          <input type="number" min={1} className={field} value={end} onChange={e => edit({ end: e.target.value })} />
        </label>
      </div>
      <label className="block" htmlFor={draftId}>{t("clipCompare.draft")}</label>
      <div className="dictation-field">
        <textarea ref={draftArea} id={draftId} className={field} value={draft ?? ""} onChange={e => edit({ draft: e.target.value })} />
        <FieldDictation area={draftArea} value={draft ?? ""} onChange={value => edit({ draft: value })}
          targetKey={JSON.stringify([source.name, source.revision, source.audio_revision, lang, kind, start, end, reference?.reference_id])} inset />
      </div>
      <button type="button" className={secondary} disabled={!valid || loading} onClick={() => void prepare()}>
        {t(loading ? "voices.transferWorking" : "clipCompare.prepare")}
      </button>
      {error && <p role="alert">{error}</p>}
      {reference && <>
        <p>{t("clipCompare.modes")}</p>
        {reference.modes.map(({ engine, mode }) =>
          <div key={engine + mode}>{engine} · {t(mode === "timbre" ? "clipCompare.timbre" : "clipCompare.refText")}</div>)}
        {!reference.modes.length && <p>{t("clipCompare.none")}</p>}
        <button type="button" disabled={loading} className={secondary} onClick={onReady}>
          {t("clipCompare.use")}
        </button>
      </>}
    </section>
  );
}
