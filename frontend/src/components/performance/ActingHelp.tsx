import { createContext, useContext, useId, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { ActingContext, type ActingEditor } from "../../lib/performance/editor";
import { castRoles, MannerContext } from "../../lib/performance/actingHelp";
import { requestStyle, type StyleTarget } from "../../lib/performance/roleStyles";
import type { SpeechProject } from "../../lib/speech";
import StyleEditor from "./StyleEditor";
import StyleUndoNotice from "./StyleUndoNotice";

const RoleSources = createContext<ReadonlyMap<string, Set<string>> | null>(null);

type Opening = {
  editor: ActingEditor;
  project: SpeechProject;
  target: StyleTarget;
  source: HTMLButtonElement;
  parents: HTMLElement[];
  portal: HTMLElement;
};

export function MannerHost({ pid, project, children }: { pid: string; project: SpeechProject; children?: ReactNode }) {
  const editor = useContext(ActingContext);
  const [opening, setOpening] = useState<Opening>();
  const roles = useMemo(() => editor?.style ? castRoles(project, editor) : null, [project, editor]);
  const sources = useMemo(() => {
    const eligible = new Map<string, Set<string>>();
    if (!editor?.style || !roles) return eligible;
    for (const chapter of project.chapters) for (const block of chapter.blocks) {
      const { speaker, id } = block;
      const scope = editor.scopes.get(id);
      if (block.hidden || scope?.role !== null || scope.source === "off" || roles.has(speaker)
        || !block.text?.trim() || !id.trim() || !speaker.trim() || !Object.hasOwn(project.cast, speaker)
        || !project.cast[speaker]?.trim()) continue;
      const ids = eligible.get(speaker) ?? new Set<string>();
      ids.add(id);
      eligible.set(speaker, ids);
    }
    return eligible;
  }, [project, roles, editor]);
  if (opening && (opening.editor !== editor || opening.project !== project
    || editor.pid !== pid || !editor.style?.current())) setOpening(undefined);

  useLayoutEffect(() => {
    if (!opening) return;
    return () => queueMicrotask(() => {
      if (document.activeElement !== document.body) return;
      if (opening.source.isConnected) opening.source.focus();
      for (const parent of opening.parents) {
        if (document.activeElement !== document.body) break;
        if (parent.isConnected) parent.querySelector<HTMLElement>("button:not(:disabled), textarea, input")?.focus();
      }
    });
  }, [opening]);

  const value = editor?.style && roles ? {
    pid, roles,
    open(target: StyleTarget, source: HTMLButtonElement) {
      if (opening || editor.pid !== pid || !editor.style?.current()) return;
      source.focus();
      const parents: HTMLElement[] = [];
      for (let parent = source.parentElement; parent; parent = parent.parentElement) {
        parents.push(parent);
        if (parent.matches("main,dialog")) break;
      }
      setOpening({
        editor, project, target, source, parents,
        // Delivery is in the native top layer; a body portal would be inert.
        portal: source.closest("dialog") ?? document.body,
      });
    },
  } : null;
  return <MannerContext.Provider value={value}>
    <RoleSources.Provider value={sources}>{children}</RoleSources.Provider>
    {!opening && editor?.pid === pid && editor.style?.current() && <StyleUndoNotice />}
    {opening && createPortal(
      <div className="[&>div>div]:max-w-[96%] [&>div>div]:max-h-[94%] [&_select]:max-w-full [&_input]:max-w-full">
        <StyleEditor target={opening.target} onClose={() => setOpening(undefined)} />
      </div>, opening.portal)}
  </MannerContext.Provider>;
}

export default function ActingHelp({ speaker, blockId }: { speaker: string; blockId?: string }) {
  const { t } = useTranslation();
  const id = useId();
  const host = useContext(MannerContext);
  const editor = useContext(ActingContext);
  const sources = useContext(RoleSources)?.get(speaker);
  if (!host || !editor?.style) return null;
  const current = host.pid === editor.pid && editor.style.current();
  const anchor = blockId === undefined ? sources?.values().next().value : sources?.has(blockId) && blockId;
  const role = host.roles.get(speaker);
  const scope = blockId === undefined ? undefined : editor.scopes.get(blockId);
  const reason = !current ? t("fk038.stale")
    : !role || (blockId !== undefined && scope?.role !== role) ? t("fk038.noRole")
    : scope?.source === "off" ? t("fk038.off") : null;
  return <div className="min-w-0 wrap-anywhere text-[12px]">
    <button type="button" aria-haspopup="dialog" aria-disabled={!!reason} aria-describedby={reason ? id : undefined}
      className="max-w-full rounded-md border border-[var(--color-border)] px-2 py-1 hover:border-[var(--color-accent)] aria-disabled:text-[var(--color-muted)]"
      onKeyDown={event => event.stopPropagation()}
      onClick={event => {
        event.stopPropagation();
        if (!reason && role) host.open({
          character_id: role, target: blockId === undefined ? "default" : { block: { block_id: blockId } },
        }, event.currentTarget);
      }}>{blockId === undefined ? t("fk038.role") : t("fk038.block")}</button>
    {reason && <p id={id} className="text-[var(--color-muted)]">{reason}</p>}
    {current && anchor && <CreateRole key={JSON.stringify([editor.pid, editor.revision, speaker, anchor])}
      editor={editor} speaker={speaker} blockId={anchor} reason={id} />}
  </div>;
}

function CreateRole({ editor, speaker, blockId, reason }: {
  editor: ActingEditor; speaker: string; blockId: string; reason: string;
}) {
  const { t } = useTranslation();
  const [confirmed, setConfirmed] = useState<ActingEditor>();
  const [pending, setPending] = useState(false);
  const [failed, setFailed] = useState(false);
  const writing = useRef(false);
  return <div data-mcp-secret="acting-role" onClick={event => event.stopPropagation()}
    onKeyDown={event => event.stopPropagation()}>
    <label><input type="checkbox" checked={confirmed === editor} disabled={pending}
      onChange={event => setConfirmed(event.target.checked ? editor : undefined)} />
      {t("firstActingRole.confirm", { speaker })}</label>
    <button type="button" aria-describedby={reason} disabled={pending || confirmed !== editor}
      className="rounded-md border border-[var(--color-border)] px-2 py-1 disabled:opacity-50"
      onClick={async () => {
        if (writing.current || confirmed !== editor || !editor.style) return;
        writing.current = true;
        setPending(true);
        setFailed(false);
        try {
          await requestStyle(editor.style, editor.revision, { create_role: { block_id: blockId, speaker, confirmed: true } });
        } catch {
          writing.current = false;
          setPending(false);
          setConfirmed(undefined);
          setFailed(true);
        }
      }}>{t("firstActingRole.create")}</button>
    {failed && <p role="alert">{t("firstActingRole.failed")}</p>}
  </div>;
}
