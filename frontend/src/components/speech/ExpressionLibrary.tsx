import { useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type RefObject } from "react";
import { useTranslation } from "react-i18next";
import { Star } from "lucide-react";
import { changeOccurrence, expressions, filterExpressions, insertExpression, occurrences } from "../../lib/expressionLibrary";
import type { EngineCaps } from "../../lib/speech";
import { expressionMeaning } from "../../lib/expressionMeaning";
import en from "../../locales/en.json";

const storageKey = "speech.expressionFavorites";
const control = "min-w-0 max-w-full rounded-md border border-[var(--color-border)] bg-[var(--color-surface)] px-2 py-1 hover:border-[var(--color-accent)] disabled:opacity-40";

type Favorites = { keys: Set<string>; readError?: string; writeError?: string };
let snapshot: Favorites | undefined;
const listeners = new Set<() => void>();

function subscribeFavorites(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
    if (!listeners.size) snapshot = undefined;
  };
}

function getFavorites(): Favorites {
  if (snapshot) return snapshot;
  try {
    const raw = localStorage.getItem(storageKey);
    const keys: unknown = raw === null ? [] : JSON.parse(raw);
    if (!Array.isArray(keys) || !keys.every(key => typeof key === "string")) {
      throw new TypeError(storageKey);
    }
    snapshot = { keys: new Set<string>(keys) };
  } catch (error) {
    snapshot = { keys: new Set<string>(), readError: String(error) };
  }
  return snapshot;
}

function toggleFavorite(key: string) {
  const { keys, readError } = getFavorites();
  const next = new Set(keys);
  if (!next.delete(key)) next.add(key);
  snapshot = { keys: next, readError };
  // An unreadable list may still contain favourites from other engines.
  if (readError === undefined) {
    try {
      localStorage.setItem(storageKey, JSON.stringify([...next]));
    } catch (error) {
      snapshot.writeError = String(error);
    }
  }
  for (const listener of listeners) listener();
}

type Props = {
  caps: EngineCaps;
  area: RefObject<HTMLTextAreaElement | null>;
  value: string;
  commit: (text: string) => void;
  locked: boolean;
};

export default function ExpressionLibrary(props: Props) {
  return <EngineLibrary key={props.caps.id} {...props} />;
}

function EngineLibrary({ caps, area, value, commit, locked }: Props) {
  const { t } = useTranslation();
  const [query, setQuery] = useState("");
  const [category, setCategory] = useState("");
  const [onlyStars, setOnlyStars] = useState(false);
  const { keys: favorites, readError, writeError } = useSyncExternalStore(subscribeFavorites, getFavorites);
  const [chosen, setChosen] = useState("");
  const [warning, setWarning] = useState(false);
  const pending = useRef<ReturnType<typeof changeOccurrence> | null>(null);
  const tags = useMemo(() => expressions(caps), [caps]);
  const existing = useMemo(() => occurrences(value, tags), [value, tags]);
  const label = (key: string) => Object.hasOwn(en.tags, key) ? t(`tags.${key as keyof typeof en.tags}`) : key;
  const results = filterExpressions(tags, category, query, onlyStars ? favorites : null, label, tag => {
    const meaning = expressionMeaning(tag);
    return meaning ? t(`expressionMeaning.${meaning[0]}`) : "";
  });
  const current = results.find(tag => tag.key === chosen) ?? results[0];
  const meaning = current && expressionMeaning(current);
  const sample = meaning ? t(`expressionSample.${meaning[1]}`) : t("expression.sample");
  useLayoutEffect(() => {
    const edit = pending.current;
    pending.current = null;
    const input = area.current;
    if (!edit || value !== edit.text || !input) return;
    const offset = (at: number) => value.slice(0, at).replace(/\r\n?/g, "\n").length;
    input.focus();
    input.setSelectionRange(offset(edit.from), offset(edit.to));
    input.setAttribute("data-expression-undo", "true");
  }, [value, area]);

  const apply = (edit: ReturnType<typeof insertExpression>) => {
    // Offsets belong to the committed block. Never apply them to a newer uncommitted draft.
    if (locked || !area.current?.isConnected || area.current.value !== value.replace(/\r\n?/g, "\n")) return;
    if (!edit) {
      setWarning(true);
      area.current.focus();
      return;
    }
    setWarning(false);
    if (edit.text === value) return;
    pending.current = edit;
    commit(edit.text);
  };
  const insert = (beginning: boolean) => {
    const input = area.current;
    if (!input || !current) return;
    apply(insertExpression(value, input.selectionStart, input.selectionEnd, current, beginning));
  };
  return (
    <details className="rounded-md border border-[var(--color-border)] p-2 text-[12px]">
      <summary className="cursor-pointer">{t("speech.tagsTitle")} · {caps.name}</summary>
      {!tags.length ? <p>{t("tags.none", { engine: caps.name })}</p> : (
        <div className="mt-2 space-y-2">
          <div className="flex flex-wrap items-center gap-1">
            <input type="search" value={query} aria-label={t("expression.search")} placeholder={t("expression.search")}
              className={control + " flex-1"} onChange={event => setQuery(event.target.value)} />
            <select className={control} aria-label={t("expression.category")} value={category} onChange={event => setCategory(event.target.value)}>
              <option value="">{t("expression.all")}</option>
              {[...new Set(tags.map(tag => tag.category))].map(key => <option key={key} value={key}>{label(key)}</option>)}
            </select>
            <label><input type="checkbox" checked={onlyStars} onChange={event => setOnlyStars(event.target.checked)} /> {t("expression.favorites")}</label>
          </div>
          {readError !== undefined && <p role="alert">{t("prefs.loadFailed", { error: readError })}</p>}
          {writeError !== undefined && <p role="alert">{t("prefs.saveFailed", { error: writeError })}</p>}
          {current ? <>
            <div className="flex gap-1">
              <select className={control + " flex-1"} aria-label={t("speech.tagsTitle")} value={current.key}
                onChange={event => { setChosen(event.target.value); setWarning(false); }}>
                {results.map(tag => <option key={tag.key} value={tag.key}>{label(tag.category)} · {label(tag.value)}</option>)}
              </select>
              <button type="button" className={control} aria-label={t("expression.favorite")} aria-pressed={favorites.has(current.key)}
                onClick={() => toggleFavorite(current.key)}><Star size={14} fill={favorites.has(current.key) ? "currentColor" : "none"} /></button>
            </div>
            <p aria-live="polite">
              {meaning && <strong className="mr-2">{t(`expressionMeaning.${meaning[0]}`)}</strong>}
              <span className="text-[var(--color-muted)]">{t(`expression.${current.place}`)}</span>
            </p>
            <code className="block wrap-anywhere">{current.open}{current.close && "…"}{current.close}</code>
            {(meaning || current.place !== "glued") &&
              <p className="wrap-anywhere">{t("expression.example", { text: insertExpression(sample, 0, sample.length, current, true)?.text })}</p>}
            <div className="flex flex-wrap gap-1">
              <button type="button" className={control} disabled={locked}
                onClick={() => insert(false)}>{t(current.close ? "expression.wrap" : current.place === "sentence" ? "expression.sentenceStart" : "expression.cursor")}</button>
              {!current.close && <button type="button" className={control} disabled={locked}
                onClick={() => insert(true)}>{t("expression.start")}</button>}
            </div>
            {warning && current.close && <p role="alert">{t("expression.scope")}</p>}
          </> : <p role="status">{t("expression.empty")}</p>}
          {existing.map(item => (
            <div key={item.start} className="flex flex-wrap items-center gap-1">
              <code className="wrap-anywhere">{item.tag.open}</code>
              {current && current.key !== item.tag.key && !!current.close === !!item.tag.close &&
                <button type="button" className={control} disabled={locked}
                  onClick={() => apply(changeOccurrence(value, item, current))}>{t("expression.replace")}</button>}
              <button type="button" className={control} disabled={locked}
                onClick={() => apply(changeOccurrence(value, item, null))}>{t("prosody.remove")}</button>
            </div>
          ))}
        </div>
      )}
    </details>
  );
}
