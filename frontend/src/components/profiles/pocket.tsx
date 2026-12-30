import { useTranslation } from "react-i18next";
import type { ProfileProps } from "../../lib/modelRoutes";

// eslint-disable-next-line react-refresh/only-export-components -- ProfileSlot discovers both exports in the same module.
export const identity = { slug: "pocket", stages: ["tts"] } as const;

export function Renderer({ stage }: ProfileProps) {
  const { t } = useTranslation();
  return <p role="status" className="min-w-0 text-xs text-warn wrap-anywhere">
    {stage === "tts" ? t("modelPocket.unavailable") : t("speech.engineUnavailable")}
  </p>;
}
