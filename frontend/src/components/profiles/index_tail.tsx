import { useTranslation } from "react-i18next";
import type { ProfileProps } from "../../lib/modelRoutes";
import Hint from "../Hint";

// eslint-disable-next-line react-refresh/only-export-components -- ProfileSlot discovers both exports together.
export const identity = { slug: "index_tail", stages: ["tts"] } as const;

const trim = "trim_tail_noise";

function supportsTrim(props: ProfileProps): props is ProfileProps & {
  request: { trim_tail_noise?: boolean };
  onChange: (scope: "request", key: typeof trim, value: boolean) => boolean;
} {
  return props.stage === "tts" && !!props.release_id.trim()
    && !Object.hasOwn(props.rules.session, trim)
    && Object.entries(props.rules.request).some(([key, rule]) => key === trim && rule.type === "boolean");
}

export function Renderer(props: ProfileProps) {
  const { t } = useTranslation();
  if (!supportsTrim(props)) {
    return <p role="status" className="text-warn wrap-anywhere">{t("modelIndexTail.unavailable")}</p>;
  }
  if (Object.keys(props.session).length || Object.entries(props.request).some(
    ([key, value]) => key !== trim || typeof value !== "boolean"
  )) {
    return <p role="alert" className="text-warn">{t("modelSettings.invalid")}</p>;
  }
  return <div className="flex min-w-0 items-start gap-2 text-xs text-text wrap-anywhere">
    <label className="flex min-w-0 items-start gap-2">
      <input type="checkbox" className="accent-accent focus-visible:outline-accent"
        disabled={!props.allowed} checked={props.request.trim_tail_noise === true}
        onChange={event => {
          if (props.allowed) props.onChange("request", trim, event.currentTarget.checked);
        }} />
      {t("modelIndexTail.trim")}
    </label>
    <Hint text={t("modelIndexTail.hint")} />
  </div>;
}
