import { useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { byPerson, PERSON_ONLY } from "../../lib/person";
import { watchTransfers, type Inbox, type TransferCard } from "../../lib/transferReview";

function Review({ card }: { card: TransferCard }) {
  const { t, i18n } = useTranslation();
  const [open, setOpen] = useState(false);
  const [heard, setHeard] = useState(false);
  const [failed, setFailed] = useState(false);
  const player = useRef<HTMLAudioElement>(null);
  const playing = useRef(false);
  const { request, audio, busy, act } = card;
  useLayoutEffect(() => {
    const element = player.current;
    if (!audio || !element || !open) return;
    const url = URL.createObjectURL(audio);
    element.src = url;
    return () => {
      playing.current = false;
      element.pause();
      element.removeAttribute("src");
      element.load();
      URL.revokeObjectURL(url);
    };
  }, [audio, open]);

  const number = (value: number) => value.toLocaleString(i18n.language, { maximumSignificantDigits: 17 });
  const title = t(`transferReview.${request.kind}`);
  const operation = request.kind === "suggest" && request.input.operation;
  return <section role="region" aria-label={title} data-author-request="" data-mcp-secret="" {...PERSON_ONLY}
    onKeyDown={event => event.stopPropagation()}
    className="fixed bottom-16 right-4 z-[80] max-w-[min(92vw,520px)] max-h-[75vh] overflow-auto grid gap-3 rounded-xl border bg-[var(--color-surface)] p-3 shadow-xl text-sm [overflow-wrap:anywhere]">
    <button type="button" aria-expanded={open} disabled={busy} className="text-left font-semibold"
      onClick={event => { if (byPerson(event)) setOpen(!open); }}>{t("bridge.agent")} · {title} · {t(open ? "transferReview.hide" : "transferReview.review")}</button>
    {open && <>
      {request.kind === "reference" && <>
        <p><bdi>{request.name}</bdi> · {t(`transferReview.${request.source}`)} · <bdi>{request.lang}</bdi></p>
        <p>{t("transferReview.range", { start: number(request.span.start / request.rate), end: number(request.span.end / request.rate) })}</p>
        {request.draft && <p dir="auto" className="whitespace-pre-wrap">{request.draft}</p>}
      </>}
      {request.kind === "suggest" && operation && <>
        <p>{t("transferHelp.to")} {t(`transferHelp.${request.recipient.provider}`)} · <bdi className="whitespace-pre-wrap">{request.recipient.model}</bdi></p>
        {request.recipient.address && <bdi dir="ltr">{request.recipient.address}</bdi>}
        <p>{operation === "punctuate" ? t("transferHelp.punctuate") :
          t("transferHelp.target", { lang: operation.translate.lang, seconds: number(operation.translate.duration_s) })}</p>
        <p dir="auto" className="whitespace-pre-wrap">{request.input.text}</p>
        {request.input.provider !== "local" && <strong>{t("transferReview.external")}</strong>}
      </>}
      {request.kind === "keep" && <p className="whitespace-pre-wrap"><bdi>{request.name}</bdi> · {t("transferReview.listen")}</p>}
      {request.kind !== "suggest" && (!audio ?
        <button type="button" disabled={busy} onClick={event => { if (byPerson(event)) act("audio"); }}>{t("transferReview.audio")}</button>
        : <audio ref={player} controls controlsList="nodownload noremoteplayback" className="w-full min-w-0"
          aria-label={t("transferReview.audio")}
          onPlaying={event => { playing.current = byPerson(event) && !event.currentTarget.paused; }}
          onPause={() => { playing.current = false; }}
          onSeeking={() => { playing.current = false; }}
          onTimeUpdate={event => {
            if (byPerson(event) && playing.current && !event.currentTarget.seeking && event.currentTarget.currentTime > 0) setHeard(true);
          }}
          onError={() => { setFailed(true); setHeard(false); }} />)}
      {failed && <p role="alert">{t("transferReview.failed")}</p>}
      <fieldset disabled={busy} className="flex flex-wrap gap-4 min-w-0">
        <button type="button" onClick={event => { if (byPerson(event)) act("reject"); }}>{t("fk059.reject")}</button>
        <button type="button" disabled={failed || request.kind === "keep" && !heard}
          onClick={event => { if (byPerson(event)) act("approve"); }}>
          {t(request.kind === "suggest" ? "transferHelp.send" : request.kind === "keep" ? "transferReview.save" : "transferReview.allow")}
        </button>
      </fieldset>
    </>}
  </section>;
}

export default function TransferReview() {
  const { t } = useTranslation();
  const [{ card, failed }, setInbox] = useState<Inbox>({});
  useLayoutEffect(() => watchTransfers(setInbox), []);
  if (card) return <Review key={card.request.id} card={card} />;
  return failed ? <p role="alert" data-mcp-secret="" {...PERSON_ONLY}
    className="fixed bottom-16 right-4 z-[80] max-w-[90vw] rounded-xl bg-[var(--color-surface)] p-3">{t("transferReview.failed")}</p> : null;
}
