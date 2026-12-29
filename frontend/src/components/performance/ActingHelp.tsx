import { useContext, useId, useLayoutEffect, useMemo, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { ActingContext, type ActingEditor } from "../../lib/performance/editor";
import { castRoles, MannerContext } from "../../lib/performance/actingHelp";
import type { StyleTarget } from "../../lib/performance/roleStyles";
import type { SpeechProject } from "../../lib/speech";
import StyleEditor from "./StyleEditor";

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
    {children}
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
  if (!host || !editor?.style) return null;
  const role = host.roles.get(speaker);
  const scope = blockId === undefined ? undefined : editor.scopes.get(blockId);
  const reason = host.pid !== editor.pid || !editor.style.current() ? t("fk038.stale")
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
  </div>;
}
