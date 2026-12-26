import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useEscapeLayer } from "../../lib/escape";
import type { VoiceFilter } from "../../lib/voiceFilter";
import { changeViews, readViews, VIEW_KEY } from "../../lib/voiceSavedViews";

const control = "max-w-full min-h-8 rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)] px-2 hover:border-[var(--color-accent)]";

export default function VoiceSavedViews({ filter, onApply }: {
  filter: VoiceFilter;
  onApply: (filter: VoiceFilter) => void;
}) {
  const { t } = useTranslation();
  const [{ views, errorCode: error }, setState] = useState(readViews);
  const [id, setId] = useState("");
  const [editing, setEditing] = useState<"create" | "rename" | null>(null);
  const [name, setName] = useState("");
  const opener = useRef<HTMLButtonElement | null>(null);
  const picker = useRef<HTMLSelectElement>(null);
  const selected = views.find(view => view.id === id);

  useEffect(() => {
    function refresh(event: StorageEvent) {
      if (event.key !== VIEW_KEY && event.key !== null) return;
      const state = readViews();
      setState(state);
      if (!state.views.some(view => view.id === id)) {
        setId("");
        if (editing === "rename") setEditing(null);
      }
    }
    window.addEventListener("storage", refresh);
    return () => window.removeEventListener("storage", refresh);
  }, [id, editing]);

  function close() {
    setEditing(null);
    setState(previous => previous.errorCode === "required" || previous.errorCode === "duplicate"
      ? { views: previous.views } : previous);
    opener.current?.focus();
  }
  useEscapeLayer(close, editing !== null, false);

  function commit(change: Parameters<typeof changeViews>[0]) {
    const state = changeViews(change);
    setState(state);
    if (state.errorCode) return;
    if (change.type === "create") setId(state.views[state.views.length - 1].id);
    if (change.type === "delete") {
      setId("");
      picker.current?.focus();
    } else close();
  }

  return (
    <div className="flex flex-wrap items-center gap-2 text-xs min-w-0">
      <button type="button" className={control} onClick={event => {
        opener.current = event.currentTarget;
        setName("");
        setEditing("create");
      }}>{t("voiceviews.create")}</button>
      <select ref={picker} className={control} aria-label={t("voiceviews.list")} value={selected?.id ?? ""}
        onChange={event => { setId(event.target.value); setEditing(null); }}>
        <option value="">{t(!views.length && !error ? "voiceviews.empty" : "voiceviews.list")}</option>
        {views.map(view => <option key={view.id} value={view.id}>{view.name}</option>)}
      </select>
      {selected && <>
        <button type="button" className={control} onClick={() => onApply({ ...selected.filter })}>{t("voiceviews.apply")}</button>
        <button type="button" className={control} onClick={event => {
          opener.current = event.currentTarget;
          setName(selected.name);
          setEditing("rename");
        }}>{t("voiceviews.rename")}</button>
        <button type="button" className={control} onClick={() => {
          setEditing(null);
          commit({ type: "delete", id });
        }}>{t("voiceviews.remove")}</button>
      </>}
      {editing && <form key={editing} className="flex flex-wrap items-center gap-2 min-w-0" onSubmit={event => {
        event.preventDefault();
        commit(editing === "create" ? { type: editing, name, filter } : { type: editing, id, name });
      }}>
        <input autoFocus className={control} aria-label={t("voiceviews.name")} placeholder={t("voiceviews.name")}
          value={name} onChange={event => setName(event.target.value)} />
        <button className={control} type="submit">{t("voices.save")}</button>
        <button className={control} type="button" onClick={close}>{t("voices.cancel")}</button>
      </form>}
      {error && <span role="alert" className="text-[var(--color-warn)]">{t(`voiceviews.${error}`)}</span>}
    </div>
  );
}
