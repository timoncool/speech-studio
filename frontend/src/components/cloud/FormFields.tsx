import { useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { CloudField } from "../../lib/cloud";
import FieldDictation from "../FieldDictation";

const password = /(?:^|[^\p{L}\p{N}])(?:password|passwd|pass ?phrase|pwd|пароль|contraseña|senha|mot de passe)(?![\p{L}\p{N}])|密码|密钥|令牌/iu;
const credentialPair = /(?:^| )(?:api|client|private|access|signing|auth|encryption|refresh|bearer|session|security) ?(?:key|token|secret)\b/i;
const localizedCredential = /^(?:(?:clé|clef|jeton|clave|chave|token) (?:d['’]|de |api|priv)|(?:ключ|токен) (?:доступа|авторизации|api)|(?:секретный|приватный) ключ)/i;

function isCredential(name: string, displayLabel: boolean) {
  const text = name.normalize("NFKC").replace(/(\p{Ll})(\p{Lu})/gu, "$1 $2")
    .replace(/[-_\s]+/g, " ").replace(/[\s:*]+$/u, "").trim();
  if (password.test(text) || credentialPair.test(text) || localizedCredential.test(text)) return true;
  // A provider identifier can end in "_key"; a display label can end in "minor key".
  if (!displayLabel && /(?:^| )(?:key|token|secret)$/i.test(text)) return true;
  return /^(?:key|token|secret|ключ|токен|clé|clef|jeton|clave|chave)(?:\s*\([^)]*\)| optional| required)?$/i.test(text);
}

function LongField({ field, value, onChange, className }: {
  field: CloudField; value: string; onChange: (text: string) => void; className: string;
}) {
  const area = useRef<HTMLTextAreaElement>(null);
  const [schema, setSchema] = useState({ field, revision: 0 });
  if (schema.field !== field) setSchema({ field, revision: schema.revision + 1 });
  const secret = isCredential(field.key, false) || isCredential(field.label, true)
    || (field.role && isCredential(field.role, false));
  return <div className="flex items-end gap-1 text-[11px] text-[var(--color-muted)]">
    <label className="min-w-0 flex-1 space-y-0.5" title={field.description}>
      <span>{field.label}{field.required ? " *" : ""}</span>
      <textarea ref={area} value={value} rows={2} maxLength={field.max_length ?? undefined}
        onChange={event => onChange(event.target.value)} className={className} />
    </label>
    {!secret && <FieldDictation area={area} value={value} onChange={onChange} targetKey={field.key + ":" + schema.revision} />}
  </div>;
}

/** The fields of a model's form built from its schema — a cloud model's settings, a music studio's song — each by its
 * type; the advanced ones behind «more». */
export default function FormFields({ fields, values, onChange }: { fields: CloudField[]; values: Record<string, unknown>; onChange: (v: Record<string, unknown>) => void }) {
  const { t } = useTranslation();
  const [more, setMore] = useState(false);
  const set = (key: string, v: unknown) => {
    const next = { ...values };
    if (v === "" || v === undefined) delete next[key]; else next[key] = v;
    onChange(next);
  };
  const box = "w-full bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px] focus:border-[var(--color-accent)] focus:outline-none";
  const control = (f: CloudField) => {
    const v = values[f.key] ?? f.default ?? "";
    switch (f.type) {
      case "boolean":
        return <input type="checkbox" checked={Boolean(values[f.key] ?? f.default)} onChange={(e) => set(f.key, e.target.checked)} className="w-4 h-4 accent-[var(--color-accent)]" />;
      case "select":
        return (
          <select value={JSON.stringify(v)} onChange={(e) => set(f.key, JSON.parse(e.target.value))} className={box}>
            {!f.required && <option value={JSON.stringify("")}>{t("cloud2.byDefault")}</option>}
            {(f.options ?? []).map((o) => <option key={JSON.stringify(o.value)} value={JSON.stringify(o.value)}>{o.label}</option>)}
          </select>
        );
      case "integer":
      case "number":
        return <input type="number" value={v === "" ? "" : Number(v)} min={f.min ?? undefined} max={f.max ?? undefined} step={f.type === "integer" ? 1 : "any"} onChange={(e) => set(f.key, e.target.value === "" ? "" : Number(e.target.value))} className={box} />;
      default:
        return <input value={String(v)} onChange={(e) => set(f.key, e.target.value)} className={box} />;
    }
  };
  const visible = fields.filter((f) => more || !f.advanced);
  return (
    <>
      {visible.map((f) => f.type === "textarea" ? (
        <LongField key={f.key} field={f} value={String(values[f.key] ?? f.default ?? "")}
          onChange={text => set(f.key, text)} className={box} />
      ) : (
        <label key={f.key} className="block space-y-0.5 text-[11px] text-[var(--color-muted)]" title={f.description}>
          <span>{f.label}{f.required ? " *" : ""}</span>
          {control(f)}
        </label>
      ))}
      {fields.some((f) => f.advanced) && <button onClick={() => setMore((m) => !m)} className="text-[11px] underline text-[var(--color-muted)]">{more ? t("cloud2.fewer") : t("cloud2.more")}</button>}
    </>
  );
}
