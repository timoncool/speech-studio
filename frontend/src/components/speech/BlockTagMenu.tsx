import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Tag } from "lucide-react";
import { insertExpression, type Expression } from "../../lib/expressionLibrary";
import { textareaText } from "../../lib/textareaSource";
import en from "../../locales/en.json";

export type TagTarget = {
  area: HTMLTextAreaElement;
  engine: string;
  source: string;
  range: { from: number; to: number } | null;
  restore: (edit: NonNullable<ReturnType<typeof insertExpression>>) => void;
};

export default function BlockTagMenu({ className, target, tags, disabled, commit }: {
  className: string;
  target?: TagTarget;
  tags?: Expression[];
  disabled: boolean;
  commit: (text: string) => void;
}) {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const [chosen, setChosen] = useState("");
  const visible = target ? textareaText(target.source) : "";
  const { from, to } = target?.range ?? { from: visible.length, to: visible.length };
  const selection = visible.slice(from, to).trim();
  const available = tags?.filter(tag => !tag.close || selection);
  const current = available?.find(tag => tag.key === chosen) ?? available?.[0];
  const blocked = disabled || !current || /\p{Surrogate}/u.test(visible)
    || [from, to].some(offset => /[\uDC00-\uDFFF]/.test(visible.charAt(offset)));
  const title = t("blockTagMenu.open");
  if (!expanded || blocked || !target || !current) {
    return <button type="button" role="menuitem" className={className + " disabled:opacity-40"}
      disabled={blocked} aria-expanded={false} onClick={() => setExpanded(true)}>
      <Tag size={13} />{title}
    </button>;
  }
  const label = (key: string) => Object.hasOwn(en.tags, key) ? t(`tags.${key as keyof typeof en.tags}`) : key;
  const insert = () => {
    const { area, source } = target;
    if (!area.isConnected || area.readOnly || area.disabled || area.value !== visible) return;
    const edit = insertExpression(source, from, to, current, false);
    if (!edit) return;
    target.restore(edit);
    commit(edit.text);
  };
  return (
    <div role="group" aria-label={title} className="space-y-1 p-1">
      <select autoFocus size={4} aria-label={title} value={current.key}
        className="w-full min-w-0 rounded-md border border-[var(--color-border)] bg-[var(--color-surface)]"
        onChange={event => setChosen(event.target.value)}
        onKeyDown={event => {
          if (event.key === "Escape") return;
          event.stopPropagation();
          if (event.key === "Enter") {
            event.preventDefault();
            if (!event.repeat && !event.nativeEvent.isComposing) insert();
          }
        }}>
        {available?.map(tag => <option key={tag.key} value={tag.key}>{label(tag.category)} · {label(tag.value)}</option>)}
      </select>
      <div aria-live="polite" className="text-[var(--color-muted)]">
        <code>{current.open}{current.close && "…"}{current.close}</code>
        <p>{t(`expression.${current.place}`)}</p>
      </div>
      <button type="button" role="menuitem" className={className} onClick={insert}>
        {t(current.close ? "expression.wrap" : current.place === "sentence" ? "expression.sentenceStart"
          : target.range ? "expression.cursor" : "blockTagMenu.end")}
      </button>
    </div>
  );
}
