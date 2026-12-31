import { useState } from "react";
import { useTranslation } from "react-i18next";
import { addRole, renameRole, roleNameAvailable } from "../../lib/blockEdits";
import { useEscapeLayer } from "../../lib/escape";
import type { SpeechProject } from "../../lib/speech";

export default function CastActions({ project, edit, role }: {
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
    if (applied) { close(role ? candidate : undefined); setName(""); }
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
