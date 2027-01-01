import { useLayoutEffect, useRef } from "react";
import { useTranslation } from "react-i18next";
import { validValue, type DraftBinding, type ProfileBinding, type unavailableProfile,
  type ProfileProps, type ProfileSelection } from "../lib/modelRoutes";

type Props = {
  unavailable?: ReturnType<typeof unavailableProfile>;
  binding: ProfileBinding | DraftBinding | null;
  values: ProfileSelection; allowed: boolean;
  onChange: ((values: ProfileSelection) => void) | null;
};

export default function ProfileSlot({ binding, values, allowed, onChange, unavailable }: Props) {
  const { t } = useTranslation();
  const current = useRef<ProfileProps["onChange"] | null>(null);
  const change: ProfileProps["onChange"] = (scope, key, value) => {
    if (!binding || !allowed || !onChange || current.current !== change || (scope !== "session" && scope !== "request")
      || !Object.hasOwn(binding.rules[scope], key)
      || (value !== undefined && !validValue(binding.rules[scope][key], value, binding.release_id === null))) return false;
    const fields = { ...values[scope] };
    if (value === undefined) delete fields[key];
    else fields[key] = value;
    onChange({ ...values, [scope]: fields });
    return true;
  };
  useLayoutEffect(() => {
    current.current = change;
    return () => { current.current = null; };
  });
  if (!binding && !allowed && unavailable) {
    const { Renderer, stage, model } = unavailable;
    return <fieldset disabled className="min-w-0 wrap-anywhere" aria-label={t("modelSettings.title")}>
      <Renderer stage={stage} route_id={values.route_id} release_id="" unavailableModel={model}
        allowed={false} rules={{ session: {}, request: {} }} request={{}} session={{}} onChange={change} />
    </fieldset>;
  }
  if (!binding || values.route_id !== binding.route_id) {
    return <p role="status" className="text-warn">{t("speech.engineUnavailable")}</p>;
  }
  const { Renderer, stage, route_id, release_id, rules } = binding;
  return <fieldset className="min-w-0 space-y-2 wrap-anywhere" disabled={!allowed} aria-label={t("modelSettings.title")}>
    <Renderer stage={stage} model={binding.model} selectedReleaseId={binding.release_id ?? undefined} route_id={route_id} release_id={release_id ?? ""}
      allowed={allowed} rules={structuredClone(rules)} session={{ ...values.session }} request={{ ...values.request }}
      onChange={change} />
  </fieldset>;
}
