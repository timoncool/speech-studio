import { useTranslation } from "react-i18next";
import { parameters, type CopyDraft, type Role } from "../../lib/performance/roleStyles";
import type { StyleRevision } from "../../lib/performance/types";

export default function RoleMannerCopy({ roles, styles, onCopy }: {
  roles: Role[]; styles: readonly StyleRevision[]; onCopy: (draft: CopyDraft) => void;
}) {
  const { t } = useTranslation();
  const options = roles.flatMap(role => {
    const entries: [string, string][] = Object.values(role.moods).map((key, index) =>
      [t("styleAxes.mood", { number: index + 1 }), key]);
    if (role.default) entries.unshift([t("manner.base"), role.default]);
    return entries.map(([label, key]) => {
      const style = styles.find(s => s.purpose === "style" && `${s.id}@${s.rev}` === key);
      return { label: [role.character_id, label, style?.name, key].filter(Boolean).join(" · "), style, key };
    });
  });
  return <select className="w-full min-w-0" aria-label={t("manner.copy")} value="" onChange={event => {
    if (!event.target.value) return;
    const { style, key } = options[Number(event.target.value)];
    if (style) onCopy({ style_rev: key, change: { copy: parameters(style) } });
  }}>
    <option value="">{t("manner.copy")}</option>
    {options.map(({ label, style }, index) => <option key={index} value={index} disabled={!style}>{label}</option>)}
  </select>;
}
