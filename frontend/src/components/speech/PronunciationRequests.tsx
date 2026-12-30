import { useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useEscapeLayer } from "../../lib/escape";
import { byPerson, PERSON_ONLY } from "../../lib/person";
import type { Card } from "../../lib/pronunciationRequests";

export default function PronunciationRequests({ card }: { card: Card }) {
  const { t, i18n } = useTranslation();
  const dialog = useRef<HTMLElement>(null);
  const [hints, setHints] = useState(false);
  const { intent, status, decide, variants, busy } = card;
  const active = status === "pending";
  const revoke = ["allowed", "running", "ready", "unknown", "denied"].includes(status);
  useEscapeLayer(() => { if (!busy && !revoke) decide("close"); }, true, true, dialog);
  useLayoutEffect(() => { dialog.current?.focus(); }, []);
  const number = (n: number) => n.toLocaleString(i18n.language);
  return <section role="dialog" ref={dialog} tabIndex={-1} data-author-request="" data-mcp-secret="" {...PERSON_ONLY}
    aria-label={t("fk059.title")} onKeyDown={event => event.stopPropagation()}
    className="fixed bottom-16 right-4 z-[90] max-w-[min(92vw,600px)] max-h-[80vh] overflow-auto grid gap-3 rounded-xl border bg-[var(--color-surface)] p-4 shadow-xl">
    <strong>{t("fk059.title")} · {card.code}</strong>
    <p>{t(`fk059.${intent.kind}`)} · {t("fk059.ttl")}</p>
    <p className="whitespace-pre-wrap break-words">{intent.literal} ({number(intent.start)}–{number(intent.end)})</p>
    {intent.kind !== "ipa" && <p>{t("fk059.take", { voice: card.voice, take: number(intent.take) })} · {
      intent.kind === "stress" ? t("fk059.vowel", { index: number(intent.vowel + 1) }) : intent.pinyin}</p>}
    {variants?.map((variant, index) => <p className="whitespace-pre-wrap break-words" key={index}>{variant}</p>)}
    <p role="status">{t(`fk059.${status}`)}</p>
    {active && card.hints && <label><input type="checkbox" checked={hints} disabled={busy || !!variants}
      onChange={event => { if (byPerson(event)) setHints(event.currentTarget.checked); }} /> {t("fk059.hints")}</label>}
    <fieldset disabled={busy} className="flex gap-4">
      {active && <>
        <button type="button" onClick={event => { if (byPerson(event)) decide("reject"); }}>{t("fk059.reject")}</button>
        {!variants ? <button type="button" onClick={event => { if (byPerson(event)) decide("inspect", hints); }}>{t("fk059.inspect")}</button>
          : <button type="button" onClick={event => { if (byPerson(event)) decide("allow", hints); }}>{t("fk059.allow")}</button>}
      </>}
      {revoke ? <button type="button" onClick={event => { if (byPerson(event)) decide("revoke"); }}>{t("fk059.revoke")}</button>
        : <button type="button" onClick={event => { if (byPerson(event)) decide("close"); }}>{t("common.cancel")}</button>}
    </fieldset>
  </section>;
}
