import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { api } from "../lib/api";
import { KeyEditor, type EditorProps } from "./cloud/CloudProviders";
import { errorText } from "../lib/voices";

export function GoogleKey(props: EditorProps) {
  return <KeyEditor {...props} save={async value => ({ state: await api.saveGoogleKey(value) })} remove={api.deleteGoogleKey} />;
}

export default function GoogleTts({model,mode,onChange}: {model:string;mode:string;onChange:(key:string,value:string)=>void}) {
  const { t } = useTranslation();
  const [models,setModels] = useState<{name:string;displayName?:string;supportedGenerationMethods?:string[]}[]>([]);
  const [error,setError] = useState("");
  useEffect(() => {
    api.googleSettings().then(s => s.configured ? api.googleModels().then(r=>setModels(r.models)) : undefined).catch((e:unknown)=>setError(errorText(e)));
  },[]);
  const choice = models.find(m=>m.name === `models/${model}`);
  const supportsBatch = choice?.supportedGenerationMethods?.includes("batchGenerateContent");
  return <div className="space-y-2">
    <label className="block text-[12px]">{t("google.model")}
      <select value={model} onChange={e=>onChange("google_tts_model",e.target.value)} className="block w-full mt-1 bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md p-1">
        <option value="">{t("google.pickModel")}</option>
        {model && !choice && <option value={model}>{model}</option>}
        {models.map(m=><option key={m.name} value={m.name.replace(/^models\//,"")}>{m.displayName ?? m.name}</option>)}
      </select>
    </label>
    <label className="block text-[12px]">{t("google.mode")}
      <select value={mode || "standard"} onChange={e=>onChange("google_tts_mode",e.target.value)} className="block w-full mt-1 bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md p-1">
        <option value="standard">{t("google.standard")}</option>
        <option value="batch" disabled={!!choice && !supportsBatch}>{t("google.batch")}</option>
        <option value="auto" disabled={!!choice && !supportsBatch}>{t("google.auto")}</option>
      </select>
    </label>
    <p className="text-[11px] text-[var(--color-muted)]">{t(mode === "batch" ? "google.batchHint" : mode === "auto" ? "google.autoHint" : "google.standardHint")}</p>
    {error && <div role="alert" className="text-[11px] text-[var(--color-warn)]">{t("google.error",{detail:error})}</div>}
  </div>;
}
