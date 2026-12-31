import { useId, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { ProfileModule, ProfileProps } from "../../lib/modelRoutes";
import FieldDictation from "../FieldDictation";
import Hint from "../Hint";

type VocabularyProps = ProfileProps & {
  request: { vocabulary?: string[] };
  onChange: (scope: "request", key: "vocabulary", value: string[] | undefined) => boolean;
};

function supported(props: ProfileProps): props is VocabularyProps {
  if (props.stage !== "asr" || !("vocabulary" in props.rules.request)) return false;
  const rule = props.rules.request.vocabulary;
  if (!rule || typeof rule !== "object" || !("type" in rule) || rule.type !== "array"
    || !("items" in rule) || !rule.items || typeof rule.items !== "object"
    || !("type" in rule.items) || rule.items.type !== "string") return false;
  if (!("vocabulary" in props.request)) return true;
  const terms = props.request.vocabulary;
  return Array.isArray(terms) && terms.every(term => typeof term === "string" && !/[\r\n]/.test(term));
}

type Edit = { key: string; draft: string; rejected: boolean };

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "tcpp_vocab", stages: ["asr"] },
  Renderer: function Renderer(props: ProfileProps) {
    const { t } = useTranslation();
    const id = useId();
    const area = useRef<HTMLTextAreaElement>(null);
    const [edit, setEdit] = useState<Edit | null>(null);
    const key = JSON.stringify([props.route_id, props.release_id, props.stage, props.allowed, props.rules.request, props.request]);
    if (edit && edit.key !== key) setEdit(null);
    if (!supported(props)) return null;
    const { request, onChange, allowed } = props;
    const saved = request.vocabulary?.join("\n") ?? "";
    const draft = edit?.draft ?? saved;
    const rejected = edit?.rejected === true;
    const dirty = draft !== saved;
    const terms = draft === "" ? [] : draft.split("\n");
    const invalid = terms.length > 0x7fffffff || terms.some(term =>
      !term.trim() || term.includes("\0") || new TextEncoder().encode(term).length > 0x7fffffff);

    function discard() {
      setEdit(null);
      area.current?.focus();
    }

    return <div className="min-w-0 space-y-1 text-xs" onKeyDown={event => {
      if (dirty && event.key === "Escape" && !event.nativeEvent.isComposing) {
        event.preventDefault();
        event.stopPropagation();
        discard();
      }
    }}>
      <label htmlFor={id}>{t("tcppVocabulary.title")}</label>{" "}
      <Hint text={t("tcppVocabulary.hint")} />
      <div className="dictation-field mt-1">
      <textarea ref={area} id={id} rows={3} value={draft} disabled={!allowed}
        aria-invalid={invalid || rejected} aria-describedby={invalid || rejected ? id + "-error" : undefined}
        className="block w-full resize-y rounded-md border border-border bg-surface-2 p-2 text-text focus-visible:outline-accent"
        onChange={event => { setEdit({ key, draft: event.currentTarget.value, rejected: false }); }} />
      <FieldDictation inset area={area} value={draft}
        onChange={value => setEdit({ key, draft: value, rejected: false })}
        targetKey={JSON.stringify([key, "vocabulary"])} disabled={!allowed} />
      </div>
      {(invalid || rejected) && <p id={id + "-error"} role="alert" className="text-warn">
        {invalid ? t("tcppVocabulary.invalid") : t("speech.engineUnavailable")}
      </p>}
      {dirty && <div className="flex flex-wrap gap-2">
        <button type="button" disabled={!allowed || invalid} className="text-accent disabled:text-muted focus-visible:outline-accent"
          onClick={() => {
            const accepted = onChange("request", "vocabulary", terms.length ? terms : undefined);
            setEdit(accepted ? null : { key, draft, rejected: true });
            area.current?.focus();
          }}>{t("tcppVocabulary.apply")}</button>
        <button type="button" onClick={discard} className="text-muted focus-visible:outline-accent">
          {t("tcppVocabulary.cancel")}
        </button>
      </div>}
    </div>;
  },
};
