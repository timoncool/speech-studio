import { useTranslation } from "react-i18next";
import type { StressSource } from "../../lib/ipaAnnotations";
import { openSettings } from "../../lib/settingsNav";

function status(source: StressSource) {
  if (source.status === "verified") return "verified";
  switch (source.reason) {
    case "input_missing": return "missing";
    case "input_changed":
    case "read_failed":
    case "input_unavailable": return "disk";
    case "unsafe_file":
    case "contract_unverified": return "unsupported";
    default: return "invalid";
  }
}

export default function IpaSuggestionAccess({ enabled, disabled, sources, change }: {
  enabled: boolean;
  disabled: boolean;
  sources?: StressSource[];
  change: (enabled: boolean) => void;
}) {
  const { t } = useTranslation();
  return <div className="space-y-1">
    <label className="flex items-center gap-2">
      <input type="checkbox" checked={enabled} disabled={disabled}
        onChange={event => change(event.currentTarget.checked)} />
      {t("ipaLocal.enable")}
    </label>
    <button type="button" onClick={() => openSettings("models")}>{t("ipaLocal.models")}</button>
    {enabled && sources && <ul className="break-words">
      {sources.map(source => <li key={source.id}>
        <strong>{t(`ipaLocal.${source.id}`)}</strong>{" "}
        {source.version} · {source.license} · {t(`ipaLocal.${status(source)}`)}
      </li>)}
    </ul>}
  </div>;
}
