import { useCallback, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ApiError, SELECTION_CHANGED } from "../../lib/api";
import { ASSISTANT_CHANGED, useChatStore, validServerUrl } from "../../lib/chat";
import { suggestion, transferProvider, type Approval, type SuggestionInput } from "../../lib/voiceTransfer";

type Props = {
  text: string;
  lang: string;
  seconds?: number;
  field: string;
  secondary: string;
  accept: (draft: string) => void;
};

type Review = Approval & { input: SuggestionInput };

export default function TransferAssistant({ text, lang, seconds, field, secondary, accept }: Props) {
  const { t, i18n } = useTranslation();
  const [translate, setTranslate] = useState(false);
  const [duration, setDuration] = useState(seconds?.toString() ?? "");
  const [review, setReview] = useState<Review>();
  const [answer, setAnswer] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const active = useRef<{ controller: AbortController; token?: string; ready: boolean } | null>(null);

  const reset = useCallback(() => {
    const current = active.current;
    active.current = null;
    current?.controller.abort();
    setBusy(false);
    setReview(undefined);
    setAnswer("");
    setError("");
    if (current?.token) {
      void suggestion({ action: "cancel", token: current.token }, AbortSignal.timeout(5000)).catch(e => {
        if (e instanceof ApiError && e.code === "suggestion_expired") return;
        if (!active.current) setError(t("transferHelp.cancelFailed"));
      });
    }
  }, [t]);

  useLayoutEffect(() => {
    window.addEventListener(SELECTION_CHANGED, reset);
    window.addEventListener(ASSISTANT_CHANGED, reset);
    const unsubscribe = useChatStore.subscribe((next, previous) => {
      if (next.recipient !== previous.recipient || next.model !== previous.model) reset();
    });
    return () => {
      unsubscribe();
      window.removeEventListener(SELECTION_CHANGED, reset);
      window.removeEventListener(ASSISTANT_CHANGED, reset);
      reset();
    };
  }, [reset, text]);

  const valid = !!text.trim() && (!translate || (Number.isFinite(Number(duration)) && Number(duration) > 0));

  async function request() {
    if (!valid || busy) return;
    if (review ? !active.current?.ready || active.current.token !== review.token : active.current) return;
    const controller = new AbortController();
    const flight = { controller, token: review?.token, ready: false };
    active.current = flight;
    const signal = AbortSignal.any([controller.signal, AbortSignal.timeout(100000)]);
    setBusy(true);
    setError("");
    setAnswer("");
    try {
      const provider = await transferProvider(signal);
      signal.throwIfAborted();
      if (!review) {
        const input: SuggestionInput = {
          text, provider, operation: translate ? { translate: { lang, duration_s: Number(duration) } } : "punctuate",
        };
        const approval = await suggestion<Approval>({ action: "prepare", input }, signal);
        signal.throwIfAborted();
        const recipient = approval?.recipient;
        if (typeof approval?.token !== "string" || !approval.token.trim()) throw new ApiError("invalid_response", "");
        flight.token = approval.token;
        if (recipient?.provider !== provider || typeof recipient.model !== "string" || !recipient.model.trim() ||
            (provider === "server" && (!recipient.address || !validServerUrl(recipient.address)))) {
          throw new ApiError("invalid_response", "");
        }
        flight.ready = true;
        setReview({ ...approval, input });
      } else {
        if (provider !== review.input.provider) throw new ApiError("recipient_changed", "");
        const result = await suggestion<{ draft: string }>({
          action: "confirm", input: review.input, token: review.token,
        }, signal);
        signal.throwIfAborted();
        flight.token = undefined;
        if (typeof result?.draft !== "string" || !result.draft.trim() || result.draft.length > 240) {
          throw new ApiError("invalid_response", "");
        }
        if (await transferProvider(signal) !== provider) throw new ApiError("recipient_changed", "");
        signal.throwIfAborted();
        setReview(undefined);
        setAnswer(result.draft);
      }
    } catch (e) {
      if (controller.signal.aborted) return;
      reset();
      setError(e instanceof ApiError ? t("transferHelp.failure", { code: e.code }) : t("transferHelp.network"));
    } finally {
      if (active.current === flight) setBusy(false);
    }
  }

  return <section className="space-y-2 text-[12px]" data-mcp-secret="">
    <label className="block">{t("transferHelp.operation")}
      <select className={field} value={translate ? "translate" : "punctuate"}
        onChange={e => { reset(); setTranslate(e.target.value === "translate"); }}>
        <option value="punctuate">{t("transferHelp.punctuate")}</option>
        <option value="translate">{t("transferHelp.translate")}</option>
      </select>
    </label>
    {translate && <label className="block">{t("transferHelp.seconds")}
      <input className={field} type="number" min="0" step="any" value={duration}
        onChange={e => { reset(); setDuration(e.target.value); }} />
    </label>}
    {review && <div className="space-y-1 break-all">
      <p>{t("transferHelp.to")} <bdi>{t(`transferHelp.${review.recipient.provider}`)}</bdi> · <bdi>{review.recipient.model}</bdi></p>
      {review.recipient.provider === "server" && <p dir="ltr">{review.recipient.address}</p>}
      <p>{review.input.operation === "punctuate" ? t("transferHelp.punctuate") :
        t("transferHelp.target", { lang, seconds: Number(duration).toLocaleString(i18n.language, { maximumSignificantDigits: 17 }) })}</p>
      <p className="whitespace-pre-wrap" dir="auto">{review.input.text}</p>
    </div>}
    {answer && <div role="status">
      <p className="whitespace-pre-wrap break-words" dir="auto">{answer}</p>
      <button type="button" className={secondary} onClick={() => { reset(); accept(answer); }}>{t("transferHelp.accept")}</button>
    </div>}
    {!answer && <button type="button" className={secondary} disabled={!valid || busy} onClick={() => void request()}>
      {t(busy ? "voices.transferWorking" : review ? "transferHelp.send" : "transferHelp.preview")}
    </button>}
    {(busy || review || answer) && <button type="button" className={secondary} onClick={reset}>{t("jobs.cancel")}</button>}
    {error && <p role="alert">{error}</p>}
  </section>;
}
