import { useId, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { CloudField } from "../../lib/cloud";
import { byPerson, PERSON_ONLY } from "../../lib/person";
import FieldDictation from "../FieldDictation";

const password = /(?:^|[^\p{L}\p{N}])(?:password|passwd|pass ?phrase|pwd|пароль|contraseña|senha|mot de passe)(?![\p{L}\p{N}])|密码|密钥|令牌/iu;
const credentialPair = /(?:^| )(?:api|client|private|access|signing|(?:o ?)?auth(?: ?2(?:\.0)?)?|encryption|refresh|bearer|session|security|secret|provider|service|master|public|ssh|open ?ai|open ?router|fal|runware) ?(?:key|token|secret)\b/i;
const credentialMaterial = /(?:^| )(?:key pem|secret value|json web token|jwt token)\b|(?:^| )jwt$/i;
const providerCredential = /^(?:(?:ключ|токен) (?:(?:от|для) )?[a-z][a-z0-9.]*|[a-z][a-z0-9.]* (?:ключ|токен))$/i;
const localizedCredential = /^(?:(?:ключ|токен) (?:доступа|авторизации|api)|(?:секретный|приватный) ключ|api (?:ключ|токен))/i;
const accessLabel = /^(?:clé|clef|jeton|clave|chave|token) (?:d['’]|de )?(?:api|accès|acceso|acesso|sécurité|seguridad|segurança|privée|privada|secrète|secreta|authentification|autenticación|autenticação)(?!\p{L})/iu;
const musicalKey = /(?:^| )(?:music|musical|song|track|major|minor|melody|pitch|tonal) keys?$/i;

function isCredential(name: string, displayLabel: boolean) {
  const normalized = name.normalize("NFKC").replace(/[-_\s]+/g, " ").replace(/[\s:*]+$/u, "").trim()
    .replace(/(?:\s*\([^)]*\)| optional| required)$/i, "")
    .replace(/(key|token|secret)s\b/gi, "$1");
  const text = normalized.replace(/(\p{Ll})(\p{Lu})/gu, "$1 $2");
  if (password.test(text) || credentialPair.test(text) || credentialMaterial.test(text)
    || localizedCredential.test(text) || accessLabel.test(text) || providerCredential.test(normalized)) return true;
  if (musicalKey.test(text)) return false;
  if (!displayLabel && /(?:^| )(?:key|token|secret)$/i.test(text)) return true;
  if (displayLabel && /^(?:[\p{L}\p{N}.]+ (?:key|token|secret)|clef)$/iu.test(normalized)) return true;
  return /^(?:key|token|secret|ключ|токен|clé|jeton|clave|chave)$/i.test(text);
}

function LongField({ field, value, onChange, className }: {
  field: CloudField; value: string; onChange: (text: string) => void; className: string;
}) {
  const area = useRef<HTMLTextAreaElement>(null);
  const id = useId();
  const [schema, setSchema] = useState({ field, revision: 0 });
  if (schema.field !== field) setSchema({ field, revision: schema.revision + 1 });
  const musical = /^keys?$/i.test(field.key) && musicalKey.test(field.label.trim());
  const secret = (!musical && isCredential(field.key, false)) || isCredential(field.label, true)
    || (field.role && isCredential(field.role, false));
  return <div className="min-w-0 space-y-0.5 text-[11px] text-[var(--color-muted)]" title={field.description}>
    <label htmlFor={id}>{field.label}{field.required ? " *" : ""}</label>
    <div className={secret ? "" : "dictation-field"}>
      <textarea id={id} ref={area} value={value} rows={2} maxLength={field.max_length ?? undefined}
        onChange={event => onChange(event.target.value)} className={className} />
    {!secret && <span {...PERSON_ONLY} className="contents" onClickCapture={event => { if (!byPerson(event)) event.stopPropagation(); }}>
      <FieldDictation inset area={area} value={value} onChange={onChange} targetKey={field.key + ":" + schema.revision} />
    </span>}
    </div>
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
