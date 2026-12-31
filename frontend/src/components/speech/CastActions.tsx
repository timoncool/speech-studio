import { useId, useState, type ReactNode } from "react";
import { ChevronDown } from "lucide-react";
import { useTranslation } from "react-i18next";
import { addRole, renameRole, roleNameAvailable } from "../../lib/blockEdits";
import { useEscapeLayer } from "../../lib/escape";
import { voiceName } from "../../lib/engines";
import type { EditorModel } from "./ProjectEditor";
import type { SpeechProject } from "../../lib/speech";

export function CastRoles({ model, project, children }: {
  model: Pick<EditorModel, "speakers" | "blocks" | "engines" | "tintOf" | "countText" | "edit">;
  project: SpeechProject;
  children: (speaker: string) => ReactNode;
}) {
  const { t } = useTranslation();
  const { speakers, blocks, engines, tintOf, countText, edit } = model;
  const [selected, select] = useState<string | null>(null);
  const details = useId();
  if (selected !== null && !speakers.includes(selected)) select(null);

  const { settings } = project;
  const counts = new Map<string, { lines: number; overrides: number }>();
  for (const block of blocks) {
    if (block.hidden) continue;
    const count = counts.get(block.speaker) ?? { lines: 0, overrides: 0 };
    count.lines++;
    if (block.voice || block.own_ref?.file || (block.lang && block.lang !== settings.lang && settings.lang_voices?.[block.lang])) {
      count.overrides++;
    }
    counts.set(block.speaker, count);
  }

  return <>
    <CastActions project={project} edit={edit} onApplied={select} />
    <ul className="space-y-1 text-[11px]">
      {speakers.map(speaker => {
        const open = selected === speaker;
        const own = !settings.one_voice && project.cast[speaker];
        const voice = own || settings.voice;
        const engine = (!settings.one_voice && project.cast_engines?.[speaker]) || settings.engine;
        const label = voice ? voiceName(voice, engines, engine) : t("speech.baseVoice");
        const summary = own ? label : t("uxcast.inherited", { voice: label });
        const count = counts.get(speaker);
        return <li key={speaker}>
          <button type="button" aria-expanded={open} aria-controls={open ? details : undefined}
            className="flex w-full items-center gap-1 rounded-md border border-transparent px-1.5 py-1 text-left hover:bg-[var(--color-surface-2)] aria-expanded:border-[var(--color-accent)] focus-visible:outline-2 focus-visible:outline-[var(--color-accent)]"
            onClick={event => {
              const button = event.currentTarget;
              select(open ? null : speaker);
              requestAnimationFrame(() => button.scrollIntoView({ block: "nearest" }));
            }}
            onKeyDown={event => {
              if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
              if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
              event.preventDefault();
              event.stopPropagation();
              const row = event.currentTarget.parentElement!;
              const next = event.key === "ArrowDown" ? row.nextElementSibling : row.previousElementSibling;
              next?.querySelector("button")?.focus();
            }}>
            <span className="min-w-0 flex-1">
              <span className="flex items-baseline gap-1">
                <span title={speaker} style={{ color: tintOf(speaker) }} className={open ? "font-semibold wrap-anywhere" : "truncate font-semibold"}>{speaker}</span>
                <span className="ml-auto shrink-0 tabnum text-[var(--color-muted)]">{t("speech.castBlocks", { n: countText(count?.lines ?? 0) })}</span>
              </span>
              <span title={summary} className="block truncate">{summary}</span>
              {!!count?.overrides && <span className="block wrap-anywhere text-[var(--color-muted)]">
                {t(settings.one_voice ? "uxcast.saved" : "uxcast.overrides", { n: countText(count.overrides) })}
              </span>}
            </span>
            <ChevronDown size={13} aria-hidden="true" className={open ? "rotate-180" : ""} />
          </button>
          {open && <div id={details} className="wrap-anywhere pb-2">
            {settings.one_voice && <p className="mt-1 text-[var(--color-muted)]">{t("speech.oneVoiceHint")}</p>}
            <CastActions project={project} edit={edit} role={speaker} onApplied={select} />
            {children(speaker)}
          </div>}
        </li>;
      })}
    </ul>
  </>;
}

export default function CastActions({ project, edit, role, onApplied }: {
  onApplied?: (speaker: string) => void;
  project: SpeechProject; edit: (change: (project: SpeechProject) => SpeechProject, separate?: boolean) => void; role?: string;
}) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const [name, setName] = useState("");
  const [attempted, setAttempted] = useState(false);
  const close = (focusRole = role) => {
    setOpen(false);
    setAttempted(false);
    requestAnimationFrame(() => {
      if (document.activeElement !== document.body) return;
      Array.from(document.querySelectorAll<HTMLButtonElement>("button[data-cast-action]"))
        .find(button => button.dataset.castAction === (focusRole ?? ""))?.focus();
    });
  };
  useEscapeLayer(() => close(), open, false);
  const candidate = name.trim();
  const invalid = open && (!roleNameAvailable(project, candidate, role) || (!!role && candidate === role));
  const submit = () => {
    setAttempted(true);
    if (invalid) return;
    let applied = false;
    edit(p => { applied = role ? renameRole(p, role, candidate) : addRole(p, candidate); return p; }, true);
    if (applied) {
      onApplied?.(candidate);
      close(role || onApplied ? candidate : undefined);
      setName("");
    }
  };
  const label = role ? t("castActions.renameRole", { role }) : t("castActions.addRole");
  return open ? <div className="mt-1 space-y-1">
    <label className="block text-[11px] text-[var(--color-muted)]">{label}
      <input autoFocus value={name} onChange={e => setName(e.target.value)} onKeyDown={e => {
        if (e.key === "Enter" && !e.nativeEvent.isComposing) { e.preventDefault(); submit(); }
        if (e.key === "Escape") { e.stopPropagation(); close(); }
      }} aria-invalid={attempted && invalid} className="mt-1 block w-full min-w-0 rounded-md border border-[var(--color-border)] bg-[var(--color-surface)] px-2 py-1 text-[12px] text-[var(--color-text)]" />
    </label>
    {attempted && invalid && <p role="alert" className="text-[11px] text-[var(--color-warn)]">{t("castActions.invalidName")}</p>}
    <div className="flex flex-wrap gap-1"><button type="button" onClick={submit} className="rounded border border-[var(--color-border)] px-2 py-1">{t("castActions.save")}</button>
      <button type="button" onClick={() => close()} className="rounded border border-[var(--color-border)] px-2 py-1">{t("castActions.cancel")}</button></div>
  </div> : <button type="button" data-cast-action={role ?? ""} onClick={() => { setName(role ?? ""); setOpen(true); }}
    className="mt-1 rounded border border-[var(--color-border)] px-2 py-1 text-[11px] hover:border-[var(--color-accent)]">{label}</button>;
}
