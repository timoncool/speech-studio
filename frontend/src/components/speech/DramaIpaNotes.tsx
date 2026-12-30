import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Loader2 } from "lucide-react";
import { projectRev } from "../../lib/api";
import { openSettings } from "../../lib/settingsNav";
import { speechApi, type Block, type DramaMode, type DramaPreview, type Take } from "../../lib/speech";
import { errorText } from "../../lib/voices";

export type DramaTrial = Pick<Block, "start" | "end" | "pause_ms" | "cut_previous"> & {
  mode: DramaMode; revision: number | undefined; take: Take | null;
};

export default function DramaIpaNotes({ pid, block, text, trial }: {
  pid: string; block: string; text: string; trial: DramaTrial;
}) {
  const { t } = useTranslation();
  const { mode, revision, take } = trial;
  const [preview, setPreview] = useState<DramaPreview | null>(null);
  const [error, setError] = useState("");
  const valid = revision !== undefined && Number.isSafeInteger(revision) && revision >= 0
    && projectRev(pid) === revision && ["plain", "ipa", "compat"].includes(mode);
  useEffect(() => {
    if (!valid || revision === undefined) return;
    let live = true;
    speechApi.dramaPreview(pid, block, revision).then(value => {
      if (!live) return;
      if (!value?.id || value.source !== text || value.mode !== mode || typeof value.engine_text !== "string"
        || !value.engine_text || typeof value.available !== "boolean" || value.delivery !== null || value.quality !== null
        || (value.available ? !value.dll_sha256 || value.reason !== null : !value.reason)
        || (typeof value.expected_effective_text !== "string" &&
          !(mode === "compat" && !value.available && value.expected_effective_text === null))) {
        setError(t("fk054.invalid"));
      } else setPreview(value);
    }, e => { if (live) setError(errorText(e)); });
    return () => { live = false; };
  }, [valid, revision, pid, block, text, mode, t]);
  if (!valid || error) return <p role="alert">{error || (revision === undefined ? t("fk054.invalid") : t("speech.changedElsewhere"))}</p>;
  if (!preview) return <Loader2 size={13} className="animate-spin" />;
  const receipt = take?.drama_ipa_receipt;
  const sent = receipt && receipt.schema === "drama-ru-fixture/2" && receipt.pid === pid
    && receipt.mode === mode && receipt.id === preview.id && receipt.wire === preview.engine_text
    && receipt.delivery === "sent" && receipt.effective_text === null && receipt.quality === null
    && take.n === 1 && take.file === `${block}-1.flac` && take.text === text;
  const line = "whitespace-pre-wrap break-all";
  return <div className="space-y-1 text-[12px]">
    <p>{t("fk054.mode")} {t(`fk054.${mode}`)}</p>
    <p>{t("fk054.platform")} <button type="button" className="underline" onClick={() => openSettings("models")}>{t("speech.openModels")}</button></p>
    {!preview.available && <p role="status">{t("fk054.unavailable", { reason: preview.reason })}</p>}
    <p>{t("fk051.source")}</p><pre className={line}>{preview.source}</pre>
    <p>{t("fk054.wire")}</p><pre className={line}>{preview.engine_text}</pre>
    {preview.expected_effective_text !== null && <>
      <p>{t("fk054.forecast")}</p><pre className={line}>{preview.expected_effective_text}</pre>
    </>}
    {sent ? <>
      <p>{t("fk054.sent", { version: receipt.dll_version })}</p><pre className={line}>{receipt.wire}</pre>
    </> : take && <p role="alert">{t("fk054.invalid")}</p>}
  </div>;
}
