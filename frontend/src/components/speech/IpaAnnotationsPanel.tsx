import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ipaClient, type AuthorIpaRequest, type AuthorIpaSuggestionsRequest, type IpaTarget, type IpaView } from "../../lib/ipaAnnotations";
import IpaSuggestions from "./IpaSuggestions";
import type { Focus } from "../../lib/performance/ranges";
import IpaReadingText from "./IpaReadingText";

export type IpaAnnotationsProps = {
  target: IpaTarget;
  selection: Focus | null;
  request: AuthorIpaRequest;
  suggest?: AuthorIpaSuggestionsRequest;
  onChanged: (target: IpaTarget, revision: number) => void;
  readOnly?: boolean;
};
type Draft = { ipa: string; id?: string; focus: Focus; origin: IpaTarget };
type Preview = Awaited<ReturnType<ReturnType<typeof ipaClient>["preview"]>>;

export default function IpaAnnotationsPanel(props: IpaAnnotationsProps) {
  const [drafts, setDrafts] = useState(new Map<string, Draft>());
  const { pid, block_id, rev, text } = props.target;
  const key = JSON.stringify([pid, block_id]);
  function update(draft: Draft | undefined) {
    setDrafts(previous => {
      const next = new Map(previous);
      if (draft) next.set(key, draft);
      else next.delete(key);
      return next;
    });
  }
  return <Session key={JSON.stringify([key, rev, text, props.target.lang, !!props.readOnly])} {...props} draft={drafts.get(key)} update={update} />;
}

function Session({ target, selection, request, suggest, onChanged, readOnly, draft, update }: IpaAnnotationsProps & {
  draft?: Draft; update: (value: Draft | undefined) => void;
}) {
  const { t } = useTranslation();
  const [view, setView] = useState<IpaView | null>(null);
  const [failed, setFailed] = useState(false);
  const [busy, setBusy] = useState(false);
  const [saved, setSaved] = useState(false);
  const [preview, setPreview] = useState<Preview | null>(null);
  const generation = useRef(0);
  const { pid, block_id, rev, text } = target;
  useEffect(() => {
    const token = ++generation.current;
    // eslint-disable-next-line react-hooks/set-state-in-effect
    setView(null);
    setFailed(false);
    setPreview(null);
    setBusy(false);
    ipaClient(request).get({ pid, block_id, rev, text }).then(
      result => { if (generation.current === token) setView(result); },
      () => { if (generation.current === token) setFailed(true); },
    );
    return () => { generation.current++; };
  }, [pid, block_id, rev, text, request]);

  const match = view?.entries.find(({ source }) => source.from === selection?.from &&
    source.to === selection.to && source.expected === selection.expected);
  const editing = draft ?? (selection && { ipa: match?.ipa ?? "", focus: selection, origin: target, id: match?.id });
  const moved = editing && (editing.origin.text !== text || editing.origin.rev !== rev);
  const writable = view?.writable && !readOnly && !saved;

  async function confirmSuggestion(checked: Preview) {
    const token = generation.current;
    setBusy(true);
    setPreview(null);
    try {
      const revision = await checked.change();
      if (generation.current !== token) return;
      setSaved(true);
      onChanged(target, revision);
    } finally {
      if (generation.current === token) setBusy(false);
    }
  }

  function edit(next: Draft | undefined) {
    setPreview(null);
    setFailed(false);
    update(next);
  }

  async function submit() {
    if (!view || !writable || !editing || moved || busy) return;
    const token = generation.current;
    setBusy(true);
    setFailed(false);
    try {
      if (!preview) {
        update(editing);
        const checked = await ipaClient(request).preview(view, editing.focus, editing.ipa, editing.id);
        if (generation.current === token) setPreview(checked);
        return;
      }
      const revision = await preview.change();
      if (generation.current !== token) return;
      setSaved(true);
      update(undefined);
      onChanged(target, revision);
    } catch {
      if (generation.current === token) {
        setPreview(null);
        setFailed(true);
      }
    } finally {
      if (generation.current === token) setBusy(false);
    }
  }

  return (
    <section className="space-y-2" aria-label={t("ipaRead.title")}>
      <IpaReadingText target={target} view={view} />
      {failed && <p role="alert">{t("ipaRead.error")}</p>}
      {!view && !failed && <p role="status">{t("ipaRead.loading")}</p>}
      {view && !writable && <p role="status">{t(saved ? "ipaRead.saved" : "ipaRead.locked")}</p>}
      {view?.stale.map(note => (
        <div key={note.id} data-mcp-pronunciation="hint" className="flex flex-wrap gap-2">
          <span aria-hidden="true">{note.source.expected} · {note.ipa}</span>
          {writable && <button type="button" disabled={busy || !selection || !!draft || !!match}
            onClick={() => selection && edit({ id: note.id, ipa: note.ipa, focus: selection, origin: target })}>
            {t("ipaRead.move")}
          </button>}
        </div>
      ))}
      {writable && <fieldset disabled={busy} data-mcp-secret="" className="flex flex-wrap items-center gap-2">
        {editing ? <>
          <label>{t("ipaRead.title")}
            <input data-mcp-secret="" autoComplete="off" spellCheck={false} value={editing.ipa}
              onChange={event => edit({ ...editing, ipa: event.currentTarget.value })} />
          </label>
          <span aria-hidden="true">{editing.focus.expected}</span>
          {moved && <button type="button" disabled={!selection || (!!match && !!editing.id && match.id !== editing.id)}
            onClick={() => selection && edit({ ...editing, origin: target, focus: selection, id: editing.id ?? match?.id })}>
            {t("ipaRead.move")}
          </button>}
          <button type="button" disabled={!!moved || !editing.ipa.trim()} onClick={submit}>
            {t(preview ? "ipaRead.apply" : "ipaRead.preview")}
          </button>
          <button type="button" onClick={() => edit(undefined)}>{t("ipaRead.cancel")}</button>
        </> : <span>{t("ipaRead.select")}</span>}
      </fieldset>}
      {writable && view && selection && suggest && (!target.lang || target.lang === "ru") &&
        <IpaSuggestions key={JSON.stringify(selection)} view={view} selection={selection} request={request}
          suggest={suggest} busy={busy} confirm={confirmSuggestion} />}
    </section>
  );
}
