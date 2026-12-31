import { useTranslation } from "react-i18next";
import type { BookRemoval } from "../../lib/speech";

export default function BookRemovals({ removals, selected, blocked, onChange }: {
  removals: BookRemoval[]; selected: string[]; blocked: boolean; onChange: (ids: string[]) => void;
}) {
  const { t } = useTranslation();
  return <section className="max-h-[45%] overflow-y-auto space-y-2 rounded-md border border-[var(--color-border)] p-2 text-[12px]">
    {blocked && <p role="alert" className="text-[var(--color-warn)]">{t("idea04.edited")}</p>}
    {removals.length === 0 && <p>{t("idea04.empty")}</p>}
    {(["note", "link"] as const).map((kind) => {
      const group = removals.filter((item) => item.kind === kind);
      if (!group.length) return null;
      const all = group.every((item) => selected.includes(item.id));
      return <div key={kind} className="space-y-1">
        <button type="button" disabled={blocked} className="underline disabled:opacity-50" onClick={() => {
          const ids = new Set(selected);
          for (const item of group) { if (all) ids.delete(item.id); else ids.add(item.id); }
          onChange([...ids]);
        }}>{all ? t("idea04.removeType", { kind: t(`idea04.${kind}`) }) : t("idea04.restoreType", { kind: t(`idea04.${kind}`) })}</button>
        <ul className="space-y-2">{group.map((item) => <li key={item.id} className="break-words">
          <label className="flex items-start gap-2">
            <input type="checkbox" checked={selected.includes(item.id)} disabled={blocked}
              onChange={(event) => onChange(event.target.checked ? [...selected, item.id] : selected.filter((id) => id !== item.id))} />
            <span><strong>{t(`idea04.${kind}`)}</strong>{": "}{item.text}<span className="block text-[var(--color-muted)]">{item.before}{item.after}</span></span>
          </label>
        </li>)}</ul>
      </div>;
    })}
  </section>;
}
