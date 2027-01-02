import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { NotebookPen } from "lucide-react";
import { useEscapeLayer } from "../lib/escape";
import { requestOpen } from "../lib/openProject";
import { useStore } from "../store";
import { collectionKey, proposalTitle, readNotes, resolveSource, verifySource, type Anchor, type RangeTarget, type SourceNote } from "../lib/sourceNotes";
import type { SpeechProject } from "../lib/speech";
import type { ListenProject } from "../lib/listen";

type Props = {
  pid: string; project: SpeechProject | ListenProject; selection: RangeTarget | null;
  current: () => boolean; flushStrict: () => Promise<unknown>;
  reveal: (anchor: Anchor, play: boolean) => void | Promise<void>;
};

let destination: { pid: string; kind: Anchor["kind"]; key: string; storage: string } | undefined;
const reviewEvent = "speech:review-source-note";

export function ReviewNote({ text }: { text: string }) {
  const { t } = useTranslation();
  const [failed, setFailed] = useState(false);
  if (!text.trim().startsWith("{") || !text.includes('"sourceNote"')) return null;
  return <div data-mcp-secret="">
    <button type="button" className="underline" onClick={() => {
      setFailed(window.dispatchEvent(new CustomEvent(reviewEvent, { detail: text, cancelable: true })));
    }}>{t("idea12.review")}</button>
    {failed && <p role="alert">{t("idea12.invalid")}</p>}
  </div>;
}

export default function SourceNotes(props: Props) {
  const { t } = useTranslation();
  const [opened, setOpened] = useState<{ answer?: string; target?: typeof destination } | null>(null);
  useEffect(() => {
    const target = destination;
    destination = undefined;
    // One-shot handoff from requestOpen: destination is consumed exactly once when the effect subscribes.
    // eslint-disable-next-line react-hooks/set-state-in-effect
    if (target?.pid === props.pid && target.kind === props.project.kind) setOpened({ target });
    const review = (event: Event) => {
      if (!(event instanceof CustomEvent) || typeof event.detail !== "string") return;
      event.preventDefault();
      setOpened({ answer: event.detail });
    };
    window.addEventListener(reviewEvent, review);
    return () => window.removeEventListener(reviewEvent, review);
  }, [props.pid, props.project.kind]);
  return <>
    <button type="button" data-mcp-secret="" aria-label={t("idea12.title")} title={t("idea12.title")}
      className="shrink-0 rounded-md border border-[var(--color-border)] p-2 hover:border-[var(--color-accent)]"
      onClick={() => setOpened({})}><NotebookPen size={15} /></button>
    {opened && createPortal(<NotesDialog {...props} {...opened} close={() => setOpened(null)} />, document.body)}
  </>;
}

function NotesDialog(props: Props & { answer?: string; target?: typeof destination; close: () => void }) {
  const { t, i18n } = useTranslation();
  const dialog = useRef<HTMLDivElement>(null);
  const latest = useRef(props);
  useLayoutEffect(() => { latest.current = props; });
  useEscapeLayer(props.close, true, true, dialog);
  const [collection, setCollection] = useState<{ storage: string; raw: string | null; notes: SourceNote[] }>();
  const [query, setQuery] = useState("");
  const [title, setTitle] = useState("");
  const [rename, setRename] = useState<string>();
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [proposal, setProposal] = useState<Awaited<ReturnType<typeof resolveSource>>>();
  const [initial] = useState(props);
  const { project, pid, selection, answer, target } = initial;
  useEffect(() => {
    let active = true;
    dialog.current?.focus();
    void (async () => {
      try {
        const storage = await collectionKey();
        const raw = localStorage.getItem(storage);
        const notes = readNotes(raw);
        if (!active) return;
        setCollection({ storage, raw, notes });
        if (target) {
          const note = notes.find(n => n.key === target.key);
          if (!note || storage !== target.storage) throw new Error();
          await verifySource(note.anchor, project);
          await verifySource(note.anchor);
          if (!active) return;
          if (latest.current.project !== project || !latest.current.current()) throw new Error();
          await latest.current.reveal(note.anchor, false);
          if (active) initial.close();
        } else if (answer) {
          if (!selection || !initial.current()) throw new Error();
          const result = await resolveSource(pid, project, selection);
          const suggested = proposalTitle(answer, result);
          if (active) { setProposal(result); setTitle(suggested); }
        }
      } catch {
        if (active) setError(t(target || answer ? "idea12.invalid" : "idea12.storage"));
      }
    })();
    const changed = (event: StorageEvent) => {
      if (!event.key || event.key.startsWith("speech-studio:source-notes:")) {
        setCollection(undefined);
        setError(t("idea12.storage"));
      }
    };
    window.addEventListener("storage", changed);
    return () => { active = false; window.removeEventListener("storage", changed); };
  }, [initial, target, answer, selection, pid, project, t]);

  function save(notes: SourceNote[]) {
    if (!collection) return;
    try {
      const { storage } = collection;
      if (localStorage.getItem(storage) !== collection.raw) throw new Error();
      const raw = notes.length ? JSON.stringify(notes) : null;
      readNotes(raw);
      if (raw === null) localStorage.removeItem(storage);
      else localStorage.setItem(storage, raw);
      setCollection({ storage, raw, notes });
      setRename(undefined);
      setTitle("");
      setQuery("");
      setError("");
      if (answer) props.close();
    } catch { setError(t("idea12.storage")); }
  }

  async function act(note?: SourceNote, action: "play" | "open" | "bind" = "bind") {
    if (!collection || busy) return;
    setBusy(true);
    setError("");
    let saving = false;
    try {
      const anchor = action === "bind" && selection ? (await resolveSource(pid, project, selection)).anchor : note?.anchor;
      if (!anchor || (action === "bind" && !selection)) throw new Error();
      const other = anchor.pid !== pid || anchor.kind !== project.kind;
      if (!other) await verifySource(anchor, project);
      await verifySource(anchor);
      if (await collectionKey() !== collection.storage || !dialog.current || localStorage.getItem(collection.storage) !== collection.raw) throw new Error();
      if (other) {
        saving = true;
        await latest.current.flushStrict();
        if (!dialog.current) return;
        destination = { pid: anchor.pid, kind: anchor.kind, key: note!.key, storage: collection.storage };
        requestOpen(anchor.kind, anchor.pid);
        useStore.getState().setMode(anchor.kind);
        props.close();
        return;
      }
      if (latest.current.project !== project || !latest.current.current()) throw new Error();
      if (action !== "bind") {
        await latest.current.reveal(anchor, action === "play");
        props.close();
      } else if (note) {
        save(collection.notes.map(n => n === note ? { ...n, anchor } : n));
      } else {
        if (answer && (!proposal || proposal.anchor.fingerprint !== anchor.fingerprint)) throw new Error();
        save([...collection.notes, { key: crypto.randomUUID(), title: title.trim(), author: answer ? "assistant" : "person", anchor }]);
      }
    } catch { setError(t(saving ? "idea12.unsaved" : "idea12.invalid")); }
    finally { setBusy(false); }
  }

  const number = (value: number) => value.toLocaleString(i18n.language, { maximumFractionDigits: 4 });
  const button = "rounded border border-[var(--color-border)] px-2 py-1 hover:border-[var(--color-accent)] disabled:opacity-40";
  return <div className="fixed inset-0 z-[100] grid place-items-center bg-[var(--scrim)] p-2" data-mcp-secret="">
    <div role="dialog" aria-modal="true" aria-labelledby="source-title" ref={dialog} tabIndex={-1}
      onKeyDown={e => e.stopPropagation()} className="glass-panel w-full max-w-xl max-h-full min-h-0 overflow-y-auto overscroll-contain wrap-anywhere rounded-xl p-4 text-[13px] space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 id="source-title">{t("idea12.title")}</h2>
        <button type="button" className={button} onClick={props.close}>{t("a11y.close")}</button>
      </div>
      {error && <p role="alert" className="sticky top-0 bg-[var(--color-surface)] p-2 text-[var(--color-warn)]">{error}</p>}
      {busy && <p role="status">{t("status.working")}</p>}
      {collection && <fieldset disabled={busy} className="min-w-0 space-y-3">
        {!rename && <p>{selection ? t("idea12.range", { id: selection.id, from: number(selection.from + 1), to: number(selection.to) }) : t("idea12.select")}</p>}
        {proposal && <blockquote>{proposal.quote}</blockquote>}
        <form className="flex flex-wrap gap-2" onSubmit={e => {
          e.preventDefault();
          if (!title.trim()) return;
          if (rename) save(collection.notes.map(n => n.key === rename ? { ...n, title: title.trim() } : n));
          else void act();
        }}>
          <input aria-label={t("idea12.name")} placeholder={t("idea12.name")} maxLength={240} value={title}
            onChange={e => setTitle(e.target.value)} className="min-w-0 flex-1 rounded bg-[var(--color-surface-2)] p-2" />
          <button className={button} disabled={!title.trim() || (!rename && (!selection || (!!answer && !proposal)))}>
            {t(rename ? "idea12.rename" : answer ? "idea12.confirm" : "idea12.add")}
          </button>
          {rename && <button type="button" className={button} onClick={() => { setRename(undefined); setTitle(""); }}>{t("common.cancel")}</button>}
        </form>
        {!answer && <>
          <input aria-label={t("idea12.search")} placeholder={t("idea12.search")} value={query}
            onChange={e => setQuery(e.target.value)} className="w-full rounded bg-[var(--color-surface-2)] p-2" />
          {collection.notes.filter(n => n.title.toLocaleLowerCase(i18n.language).includes(query.trim().toLocaleLowerCase(i18n.language))).map(note => {
            const a = note.anchor;
            const here = a.kind === project.kind && a.pid === pid;
            return <article key={note.key} className="space-y-2 border-t border-[var(--color-border)] pt-2">
              <strong>{note.title}</strong>
              <p>{t(note.author === "assistant" ? "idea12.assistant" : "idea12.person")} · {t(a.kind === "speech" ? "hotkeys.modeSpeech" : "hotkeys.modeListening")} · {a.pid} · {a.id}</p>
              <p>{t(a.phrase ? "idea12.phrase" : "idea12.words", { start: number(a.start), end: number(a.end) })}</p>
              <div className="flex flex-wrap gap-2">
                <button className={button} onClick={() => void act(note, "open")}>{t("idea12.open")}</button>
                {here && <button className={button} onClick={() => void act(note, "play")}>{t("listen.play")}</button>}
                <button className={button} disabled={!selection} onClick={() => void act(note)}>{t("idea12.bind")}</button>
                <button className={button} onClick={() => {
                  setRename(note.key); setTitle(note.title); dialog.current?.querySelector("input")?.focus();
                }}>{t("idea12.rename")}</button>
                <button className={button} onClick={() => save(collection.notes.filter(n => n !== note))}>{t("idea12.remove")}</button>
              </div>
            </article>;
          })}
        </>}
      </fieldset>}
    </div>
  </div>;
}
