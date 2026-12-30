import { useTranslation } from "react-i18next";
import type { ProfileProps } from "../../lib/modelRoutes";

// eslint-disable-next-line react-refresh/only-export-components -- The slot registry reads identity and Renderer from the same module.
export const identity = { slug: "delta_qwen", stages: ["tts"] } as const;

export function Renderer({ stage, release_id }: ProfileProps) {
  const { t } = useTranslation();
  if (stage !== "tts" || release_id !== "b7ee2e8c7459c3bea99da23e3d178125a7d1713c") {
    return <p role="status" className="text-warn">{t("modelSpeech.unsupported")}</p>;
  }
  return <p role="status" data-reason="missing_contract" className="text-warn wrap-anywhere">
    {t("modelDeltaQwen.missingContract")}
  </p>;
}
