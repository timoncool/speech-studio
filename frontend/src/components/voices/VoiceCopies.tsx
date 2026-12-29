import { useLayoutEffect, useRef, useState, type Ref } from "react";
import { useTranslation } from "react-i18next";
import { ApiError, type VoiceEntry } from "../../lib/api";
import { checkCopies, InvalidReport, type CopyReport } from "../../lib/voiceCopies";
import { stopPreview } from "../../lib/voicePreview";
import { voiceLabel } from "../../lib/voices";
import VoicePreview from "./VoicePreview";

const button = "max-w-full rounded-lg border border-[var(--color-border)] px-2 py-1.5 hover:border-[var(--color-accent)] disabled:opacity-50";

export default function VoiceCopies({ shown, editing, onEdit, onStart, onRefresh, closeRef }: {
  closeRef: Ref<HTMLButtonElement>;
  shown: VoiceEntry[];
  editing: string | null;
  onEdit: (name: string) => void;
  onStart: () => void;
  onRefresh: (warning?: string) => void;
}) {
  const { t, i18n } = useTranslation();
  const count = (value: number) => value.toLocaleString(i18n.language);
  const [result, setResult] = useState<CopyReport | "loading" | "invalid" | "failed" | null>(null);
  const request = useRef<AbortController | null>(null);
  const opener = useRef<HTMLButtonElement | null>(null);
  const start = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => () => request.current?.abort(), []);
  useLayoutEffect(() => {
    if (editing) {
      stopPreview();
      if (opener.current) document.getElementById("ve-name")?.focus();
    } else if (opener.current) {
      opener.current.focus();
      opener.current = null;
    }
  }, [editing]);
  const candidates = shown.filter(v => v.card.kind !== "preset");
  const missingVersion = candidates.some(v => !v.audio_revision?.trim());
  const warning = candidates.length < 2 ? t("voicecopies.few")
    : missingVersion ? t("voicecopies.version") : null;
  async function check() {
    if (request.current || warning) return;
    const controller = new AbortController();
    request.current = controller;
    onStart();
    setResult("loading");
    try {
      const report = await checkCopies(candidates, controller.signal);
      if (!controller.signal.aborted) setResult(report);
    } catch (error) {
      if (controller.signal.aborted) return;
      if (error instanceof ApiError && error.code === "voice_source_changed") onRefresh(t("voicecopies.changed"));
      else setResult(error instanceof InvalidReport ? "invalid" : "failed");
    } finally {
      if (request.current === controller) request.current = null;
    }
  }
  function close() {
    request.current?.abort();
    request.current = null;
    setResult(null);
    start.current?.focus();
  }
  const report = typeof result === "object" ? result : null;
  const members = report && new Map(candidates.map(v => [v.name, v]));
  return (
    <section aria-label={t("voicecopies.title")} className="shrink-0 space-y-1 px-3 py-2 text-xs [overflow-wrap:anywhere] border-b border-[var(--color-border)]">
      <div className="flex flex-wrap items-center gap-2">
        <button type="button" ref={start} className={button} disabled={!!warning || result === "loading"} onClick={check}>
          {t(result ? "voicecopies.retry" : "voicecopies.title")}
        </button>
        {result && <button ref={closeRef} type="button" className={button} onClick={close}>{t("voices.close")}</button>}
        {missingVersion && candidates.length >= 2 && <button type="button" className={button} onClick={() => onRefresh()}>{t("voicecopies.reload")}</button>}
        <span className="flex-1 min-w-[min(100%,12rem)] text-[var(--color-muted)]">{warning || t("voicecopies.hint")}</span>
      </div>
      {result === "loading" && <p role="status">{t("voicecopies.loading")}</p>}
      {(result === "invalid" || result === "failed") && <p role="alert">{t(`voicecopies.${result}`)}</p>}
      {report && members && <div className="max-h-[30vh] overflow-y-auto space-y-2">
        <p role="status">{t("voicecopies.summary", { checked: count(report.checked), skipped: count(report.skipped.length) })}</p>
        {report.skipped.length > 0 ? <div className="text-[var(--color-warn)]">
          <p>{t("voicecopies.partial")}</p>
          {report.skipped.map(item => <p key={item.name}>{item.name}: {t(`voicecopies.${item.reason}`)}</p>)}
        </div> : !report.groups.length && <p>{t("voicecopies.none")}</p>}
        {report.groups.map((group, index) => (
          <div key={group.names[0]} className="rounded-lg bg-[var(--color-surface)] p-2 space-y-1">
            <h3 className="font-semibold">{t("voicecopies.group", { n: count(index + 1) })}</h3>
            <p>{group.different.length ? t("voicecopies.diff", {
              fields: new Intl.ListFormat(i18n.language).format(group.different.map(flag => t(`voicecopies.${flag}`))),
            }) : t("voicecopies.same")}</p>
            {group.names.map(name => {
              const voice = members.get(name)!;
              return <div key={name} role="group" aria-label={name} className="flex flex-wrap items-center gap-2">
                <VoicePreview voice={voice} onFailure={() => onRefresh(t("audition.unavailable"))} />
                <button type="button" className={button} onClick={event => {
                  opener.current = event.currentTarget;
                  onEdit(name);
                }}>{t("voices.edit")}: {voiceLabel(voice)} {voiceLabel(voice) !== name && <bdi>({name})</bdi>}</button>
              </div>;
            })}
          </div>
        ))}
      </div>}
    </section>
  );
}
