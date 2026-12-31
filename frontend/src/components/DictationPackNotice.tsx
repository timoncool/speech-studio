import { useTranslation } from "react-i18next";
import type { TinyAsrPackFailure } from "../lib/blockDictation";
import { openSettings } from "../lib/settingsNav";

/** The user decides which package to install. No automatic retry or microphone restart. */
export default function DictationPackNotice({ failure }: { failure: TinyAsrPackFailure }) {
  const { t, i18n } = useTranslation();
  const code = failure.language;
  // Pack variants such as ar-Levantine are not necessarily valid Intl language tags.
  const name = code && new Intl.DisplayNames(i18n?.language, { type: "language" }).of(code.split("-")[0]);
  const language = name && name !== code ? name + " (" + code + ")" : code || t("dictationTinyAsr.unspecified");
  return <div role="alert" className="max-w-80 space-y-1 text-xs wrap-anywhere text-[var(--color-warn)]">
    <p>{t("dictationTinyAsr.choose", { language })}</p>
    {failure.packages.length > 0 && <ul className="list-disc pl-4">
      {failure.packages.map(id => <li key={id}>{id}</li>)}
    </ul>}
    <button type="button" className="underline focus-visible:outline-2"
      onClick={() => openSettings(code ? "models:tinyasr/" + code : "models:tinyasr")}>
      {t("dictationTinyAsr.openSettings")}
    </button>
  </div>;
}
