import { useId, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ipaClient, ipaSuggestions, type AuthorIpaRequest, type AuthorIpaSuggestionsRequest,
  type IpaPiece, type IpaView, type StressChoice } from "../../lib/ipaAnnotations";
import type { Focus } from "../../lib/performance/ranges";
import IpaSuggestionAccess from "./IpaSuggestionAccess";

function failureKey(error: unknown) {
  if (error instanceof Error && error.name === "AbortError") return "ipaLocal.cancelled";
  if (error instanceof Error && error.name === "TimeoutError") return "ipaLocal.timeout";
  if (error && typeof error === "object" && "code" in error) {
    if (error.code === "request_expired") return "detail" in error && error.detail === "deadline"
      ? "ipaLocal.timeout" : "ipaLocal.cancelled";
    if (error.code === "storage_changed") return "ipaLocal.disk";
    if (error.code === "unsupported_language") return "ipaLocal.unsupported";
  }
  return "ipaRead.error";
}

type Preview = Awaited<ReturnType<ReturnType<typeof ipaClient>["preview"]>>;
type Props = {
  view: IpaView;
  selection: Focus;
  request: AuthorIpaRequest;
  suggest: AuthorIpaSuggestionsRequest;
  busy: boolean;
  confirm: (preview: Preview) => Promise<void>;
};

export default function IpaSuggestions({ view, selection, request, suggest, busy, confirm: confirmReading }: Props) {
  const { t, i18n } = useTranslation();
  const group = useId();
  const trigger = useRef<HTMLButtonElement>(null);
  const generation = useRef(0);
  const submitting = useRef(false);
  const [local, setLocal] = useState(false);
  const [result, setResult] = useState<Awaited<ReturnType<typeof ipaSuggestions>> | null>(null);
  const pieces = result?.pieces;
  const [choices, setChoices] = useState<StressChoice[]>([]);
  const [picked, setPicked] = useState<{ piece: IpaPiece; ipa: string } | null>(null);
  const [preview, setPreview] = useState<Preview | null>(null);
  const [loading, setLoading] = useState(false);
  const [checking, setChecking] = useState(false);
  const [failure, setFailure] = useState<ReturnType<typeof failureKey> | null>(null);
  useLayoutEffect(() => () => { generation.current++; }, []);

  function reset() {
    generation.current++;
    setLocal(false);
    setResult(null);
    setChoices([]);
    setPicked(null);
    setPreview(null);
    setLoading(false);
    setFailure(null);
    trigger.current?.focus();
  }

  async function load(next: StressChoice[], enabled = local) {
    const token = ++generation.current;
    setLocal(enabled);
    if (enabled !== local) setResult(null);
    setChoices(next);
    setPicked(null);
    setPreview(null);
    setFailure(null);
    setLoading(true);
    try {
      const response = await ipaSuggestions(suggest, view, selection, next, enabled);
      if (token === generation.current) setResult(response);
    } catch (error) {
      if (token === generation.current) {
        setResult(null);
        setFailure(failureKey(error));
      }
    } finally {
      if (token === generation.current) setLoading(false);
    }
  }

  async function submit() {
    if (!picked || busy || loading || submitting.current) return;
    submitting.current = true;
    setChecking(true);
    const token = generation.current;
    try {
      if (preview) {
        await confirmReading(preview);
      } else {
        const { start, end, source } = picked.piece;
        const checked = await ipaClient(request).preview(view, { from: start, to: end, expected: source }, picked.ipa);
        if (token === generation.current) setPreview(checked);
      }
    } catch {
      if (token === generation.current) {
        reset();
        setFailure("ipaRead.error");
      }
    } finally {
      submitting.current = false;
      if (token === generation.current || trigger.current) setChecking(false);
    }
  }

  return (
    <div data-mcp-secret="" data-mcp-pronunciation="hint" className="space-y-2 select-none"
      onCopy={event => event.preventDefault()} onKeyDown={event => {
        if (event.key === "Escape" && (pieces || loading || local) && !busy && !checking) {
          event.preventDefault();
          event.stopPropagation();
          reset();
        }
      }}>
      <button type="button" ref={trigger} disabled={busy || checking} aria-expanded={!!pieces}
        onClick={() => pieces || loading ? reset() : load([])}>
        {pieces || loading ? t("ipaRead.cancel") : t("ipaSuggest.open")}
      </button>
      <IpaSuggestionAccess enabled={local} disabled={busy || checking} sources={loading ? undefined : result?.sources}
        change={enabled => void load([], enabled)} />
      {loading && <p role="status">{t("ipaRead.loading")}</p>}
      {failure && <p role="alert">{t(failure)}</p>}
      {pieces && <fieldset disabled={busy || checking} className="space-y-1">
        <legend>{t("ipaSuggest.choose")}</legend>
        {pieces.map(piece => {
          const { start, end, source, options, vowels, reason } = piece;
          if (piece.class === "gap") return <span key={start} className="whitespace-pre-wrap">{source}</span>;
          const conflict = options.length > 1 || piece.class === "conflict" || reason === "conflicting_readings";
          return <div key={start} className="flex flex-wrap items-center gap-2">
            <strong>{source}</strong>
            {piece.class === "protected" ? <span>{t("ipaSuggest.protected")}</span> : <>
              {conflict && <span>{t("ipaSuggest.conflict")}</span>}
              {!loading && piece.local_stress_hints && <ul className="w-full">
                {piece.local_stress_conflict && <li className="font-semibold">{t("ipaLocal.conflict")}</li>}
                {piece.local_stress_hints.map(({ id, vowel, yo }, index) => <li key={index}>
                  {t(`ipaLocal.${id}`)} · {t("ipaLocal.stress", { position: (vowel + 1).toLocaleString(i18n.language) })}
                  {yo.length > 0 && t("ipaLocal.yo", { positions: yo.map(n => (n + 1).toLocaleString(i18n.language)).join(", ") })}
                </li>)}
              </ul>}
              {!conflict && !options.length && <span>{t(reason === "needs_stress" ? "ipaSuggest.stress" : "ipaSuggest.manual")}</span>}
              {vowels.length > 0 && <select aria-label={t("ipaSuggest.vowel", { word: source })}
                value={choices.find(choice => choice.start === start)?.vowel ?? ""}
                onChange={event => {
                  const value = event.currentTarget.value;
                  const next = choices.filter(choice => choice.start !== start);
                  if (value !== "") next.push({ start, end, source, vowel: Number(value) });
                  void load(next);
                }}>
                <option value="">{t("ipaSuggest.unset")}</option>
                {vowels.map(v => <option key={v.vowel} value={v.vowel}>
                  {(v.vowel + 1).toLocaleString(i18n.language)} · {Array.from(source)[v.start - start]}
                </option>)}
              </select>}
              {!loading && options.map((option, index) => (
                <label key={index} className="flex items-center gap-1">
                  <input type="radio" name={group} checked={picked?.piece === piece && picked.ipa === option.ipa}
                    onChange={() => { setPicked({ piece, ipa: option.ipa }); setPreview(null); }} />
                  {t("ipaSuggest.draft")} · {t(`ipaSuggest.${option.origin}`)} · {option.ipa}
                </label>
              ))}
            </>}
          </div>;
        })}
        <button type="button" disabled={!picked || loading} onClick={submit}>
          {t(preview ? "ipaRead.apply" : "ipaRead.preview")}
        </button>
      </fieldset>}
    </div>
  );
}
