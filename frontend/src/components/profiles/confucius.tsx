import { useTranslation } from "react-i18next";
import type { ProfileModule, ProfileProps } from "../../lib/modelRoutes";

const models = new Map([
  ["confucius4_r2t2_0_6b_q6_k", "0.6B Q6_K"],
  ["confucius4_r2t2_0_6b_iq4_xs", "0.6B IQ4_XS"],
  ["confucius4_r2t2_q4_k_m", "1.7B Q4_K_M"],
  ["confucius4_r2t2_q3_k_m", "1.7B Q3_K_M"],
  ["confucius4_r2t2_q8_0", "Q8_0"],
  ["confucius4_r2t2_f16", "F16"],
]);

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "confucius", stages: ["asr", "live"] },
  Renderer: function Renderer({ stage, allowed, unavailableModel, release_id }: ProfileProps) {
    const { t } = useTranslation();
    const variant = unavailableModel && models.get(unavailableModel);
    if (allowed || release_id || !variant || (stage !== "asr" && stage !== "live")) {
      return <p role="alert" className="text-warn">{t("speech.engineUnavailable")}</p>;
    }
    return <div role="status" className="min-w-0 space-y-1 wrap-anywhere">
      <p className="font-semibold">{stage === "live"
        ? t("modelConfucius.live", { variant }) : t("modelConfucius.offline", { variant })}</p>
      <p className="text-warn">{t("modelConfucius.missing")}</p>
    </div>;
  },
};
