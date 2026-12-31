import { useId, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { ActingEditor } from "../../lib/performance/editor";
import { checkReply, selectReading, unresolved, validatePlan, type Commit, type Draft, type ReadingSession, type ReadingTarget } from "../../lib/performance/readingEditor";
import { insertReadingRange, readingSelection } from "../../lib/performance/readingRanges";
import { editTextareaSource, textareaText } from "../../lib/textareaSource";
import FieldDictation from "../FieldDictation";

type Preview = { draft: Draft; reply: Awaited<ReturnType<typeof checkReply>> };
const button = "rounded-md border border-[var(--color-border)] px-2 py-1 disabled:opacity-40 hover:border-[var(--color-accent)]";
const field = "block w-full min-w-0 rounded-md bg-[var(--color-surface)] p-2 border border-[var(--color-border)]";
const message = (error: unknown) => error instanceof Error ? error.message : String(error);

export default function ReadingEditor({ bid, source, context, session, target, blocked, visible, saving, setSaving }: {
  bid: string; source: string; context: ActingEditor | null; session?: ReadingSession; target?: ReadingTarget;
  blocked: boolean; visible: boolean; saving: boolean; setSaving: (saving: boolean) => void;
}) {
  const { t } = useTranslation();
  const selectedId = useId();
  const [base] = useState(() => structuredClone(target!));
  const [text, setText] = useState(base.text);
  const [plan, setPlan] = useState(base.plan);
  const [language, setLanguage] = useState("ru");
  const [approved, setApproved] = useState(false);
  const [confirmed, setConfirmed] = useState(false);
  const [preview, setPreview] = useState<Preview>();
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [saved, setSaved] = useState<number>();
  const area = useRef<HTMLTextAreaElement>(null);
  const original = useRef<HTMLTextAreaElement>(null);
  const selectedArea = useRef<HTMLTextAreaElement | null>(null);
  const generation = useRef(0);
  const scope = context?.scopes.get(bid);
  const scopeKey = () => JSON.stringify([context?.pid, context?.revision, context?.scopes.get(bid),
    session?.recipe, session?.targets.get(bid), source, blocked, visible]);
  const key = scopeKey();
  const [seen, setSeen] = useState(key);
  if (seen !== key) {
    setSeen(key);
    setPreview(undefined);
    setBusy(false);
    setApproved(false);
    setConfirmed(false);
  }
  useLayoutEffect(() => {
    if (visible) area.current?.focus();
    return () => { generation.current++; };
  }, [key, visible]);
  const stale = !scope || !target || !session || !context || blocked || !visible || scope.linkedTakes.length > 0
    || (saved !== undefined && context.revision <= saved);
  const reset = () => {
    generation.current++;
    setPreview(undefined);
    setBusy(false);
    setError("");
  };
  const add = () => {
    reset();
    try {
      const el = selectedArea.current ?? area.current!;
      if (el === original.current && text !== source) throw Error("stale_source");
      const range = readingSelection(text, el.value, el.selectionStart, el.selectionEnd);
      const lang = { selected: language, effective: language, source: "segment" as const };
      const segments = insertReadingRange(text, plan.segments, { ...range, textLang: lang, speechLang: lang, profile: plan.profile });
      setPlan({ ...plan, segments });
      setConfirmed(false);
    } catch (problem) { setError(message(problem)); }
  };
  const run = async (mode: "select" | "clear" | "undo" | "save") => {
    if (stale || saving || busy || !session.current() || scopeKey() !== key) {
      setPreview(undefined);
      setError(t("speech.deliveryConflict"));
      return;
    }
    const serial = ++generation.current;
    setBusy(true);
    setError("");
    setPreview(undefined);
    try {
      if (mode === "save") {
        if (!preview || preview.draft.expected_revision !== context.revision) throw Error("stale_source");
        const { draft, reply } = preview;
        if ("select" in draft.action) validatePlan(text, plan);
        const body: Commit = { draft, preview_id: reply.preview_id, confirmed: true, request_id: crypto.randomUUID() };
        setSaving(true);
        const result = await checkReply(await session.commit(bid, body), bid, draft, target, body);
        setSaved(draft.expected_revision);
        if (result.reading && result.language_plan && result.selected_text !== undefined) {
          setText(result.selected_text);
          setPlan(result.language_plan);
        } else {
          setText(source);
          setPlan({ ...plan, segments: [] });
        }
        setConfirmed(false);
        setApproved(false);
        return;
      }
      let action: Draft["action"];
      if (mode === "clear" && target.reading) action = { clear: { selected: target.reading.selected } };
      else if (mode === "undo" && target.undo) action = { undo: { operation: target.undo.operation } };
      else if (mode === "select" && approved && confirmed) {
        if (JSON.stringify(base.reading) !== JSON.stringify(target.reading) && saved === undefined) throw Error("stale_source");
        action = await selectReading(bid, source, target, text, plan);
      } else throw Error("acting_forbidden");
      if (serial !== generation.current || !session.current() || scopeKey() !== key) throw Error("stale_source");
      const draft = { expected_revision: context.revision, action };
      const reply = await checkReply(await session.preview(bid, draft), bid, draft, target);
      if (!session.current() || scopeKey() !== key) throw Error("stale_source");
      if (serial === generation.current) setPreview({ draft, reply });
    } catch (problem) {
      if (serial === generation.current || mode === "save") setError(message(problem));
    } finally {
      if (serial === generation.current) setBusy(false);
      if (mode === "save") setSaving(false);
    }
  };
  return <fieldset hidden={!visible} disabled={saving} className="min-w-0 space-y-2">
    <label className="block">{t("readingMode.original")}
      <textarea ref={original} readOnly className={field} value={textareaText(source)}
        onSelect={e => { selectedArea.current = e.currentTarget; }} />
    </label>
    <div className="space-y-1"><label className="block" htmlFor={selectedId}>{t("readingMode.selected")}</label>
      <div className="dictation-field">
      <textarea ref={area} className={field} rows={4} value={textareaText(text)} readOnly={!!plan.segments.length}
        id={selectedId}
        onSelect={e => { selectedArea.current = e.currentTarget; }}
        onChange={e => {
          reset();
          setApproved(false);
          setConfirmed(false);
          setText(editTextareaSource(text, e.target.value, e.target.selectionStart));
        }} />
      <FieldDictation inset area={area} value={text} onChange={value => {
        reset();
        setApproved(false);
        setConfirmed(false);
        setText(value);
      }} targetKey={JSON.stringify([key, target, session?.recipe])}
        lang={plan.speechLang.effective} disabled={busy || saving || !!plan.segments.length} />
      </div>
    </div>
    {(["sourceLang", "textLang", "speechLang"] as const).map(name => unresolved(base.plan[name]) &&
      <label key={name} className="block">{t(`readingMode.${name}`)}
        <select className={field} value={unresolved(plan[name]) ? "" : plan[name].effective}
          onChange={e => {
            reset();
            setConfirmed(false);
            const code = e.target.value;
            setPlan({ ...plan, [name]: { selected: code, effective: code, source: "block" } });
          }}>
          <option value="" disabled>{t("readingMode.language")}</option>
          {["ru", "zh"].map(code => <option key={code} value={code}>{code.toUpperCase()}</option>)}
        </select>
      </label>)}
    <p>{t("readingMode.gaps", { language: plan.speechLang.effective })}</p>
    <div className="flex flex-wrap gap-2">
      <select className={button} aria-label={t("readingMode.language")} value={language} onChange={e => {
        reset();
        setConfirmed(false);
        setLanguage(e.target.value);
      }}>
        {["ru", "zh"].map(code => <option key={code} value={code}>{code.toUpperCase()}</option>)}
      </select>
      <button type="button" className={button} onClick={add}>{t("readingMode.add")}</button>
    </div>
    {plan.segments.map(segment => <div key={segment.from} className="flex flex-wrap gap-2">
      <span>{segment.expected} · {segment.speechLang.effective}</span>
      <button type="button" className={button} onClick={() => {
        reset();
        setConfirmed(false);
        setPlan({ ...plan, segments: plan.segments.filter(item => item !== segment) });
      }}>{t("readingMode.inherit")}</button>
    </div>)}
    <label className="block"><input type="checkbox" checked={approved} onChange={e => { reset(); setApproved(e.target.checked); }} /> {t("readingMode.approve")}</label>
    <label className="block"><input type="checkbox" checked={confirmed} onChange={e => { reset(); setConfirmed(e.target.checked); }} /> {t("readingMode.language")}</label>
    <p>{t("readingMode.annotation")}</p>
    <div className="flex flex-wrap gap-2">
      <button type="button" className={button} disabled={stale || busy || !approved || !confirmed} onClick={() => void run("select")}>{t("readingMode.preview")}</button>
      {target?.reading && <button type="button" className={button} disabled={stale || busy} onClick={() => void run("clear")}>{t("readingMode.clear")}</button>}
      {target?.undo && <button type="button" className={button} disabled={stale || busy} onClick={() => void run("undo")}>{t("readingMode.undo")}</button>}
    </div>
    {preview && <div className="space-y-2">
      {preview.reply.reading ? <>
        <p className="whitespace-pre-wrap">{preview.reply.selected_text}</p>
        <p>{t("readingMode.engine", { version: preview.reply.map_version })}</p>
        <pre className="whitespace-pre-wrap wrap-anywhere">{preview.reply.engine_text}</pre>
      </> : <p>{t("readingMode.original")}: {source}</p>}
      <button type="button" className={button} disabled={stale || busy} onClick={() => void run("save")}>{t("readingMode.save")}</button>
    </div>}
    {saved !== undefined && <p role="status">{t("readingMode.saved")}</p>}
    {stale && saved === undefined && <p role="alert">{t("speech.deliveryConflict")}</p>}
    {error && <p role="alert">{t("readingMode.error", { reason: error })}</p>}
  </fieldset>;
}
