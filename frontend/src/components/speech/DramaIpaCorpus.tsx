import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, type DramaRuntime } from "../../lib/api";
import { speechApi, type DramaMode } from "../../lib/speech";
import { openSettings } from "../../lib/settingsNav";
import { errorText } from "../../lib/voices";

function restriction(runtime: DramaRuntime | null, mode: DramaMode) {
  if (!runtime || !runtime.currentVersion?.trim() || runtime.currentVersion !== runtime.expectedVersion)
    return runtime?.reason || "missing_contract";
  if (runtime.state !== "confirmed") return runtime.reason || "drama_runtime_unverified";
  if (mode !== "plain" && runtime.ruIpa !== true)
    return runtime.ruIpa === false ? "drama_ipa_symbol_missing" : "missing_contract";
  return null;
}

async function readRuntime() {
  const status = await api.setupStatus();
  return status.components.find(component => component.id === "drama3")?.dramaRuntime ?? null;
}

export default function DramaIpaCorpus({ busy, setBusy, onOpen }: {
  busy: boolean; setBusy: (busy: boolean) => void; onOpen: (pid: string) => void;
}) {
  const { t } = useTranslation();
  const hint = useId();
  const [mode, setMode] = useState<DramaMode>("plain");
  const [runtime, setRuntime] = useState<DramaRuntime | null>(null);
  const [error, setError] = useState("");
  const [refresh, setRefresh] = useState(0);
  const [checking, setChecking] = useState(true);
  const key = useRef<string | null>(null);
  const pending = useRef(false);
  const submit = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => () => { pending.current = false; }, []);
  useEffect(() => {
    let live = true;
    readRuntime().then(value => { if (live) setRuntime(value); }, e => { if (live) setError(errorText(e)); })
      .finally(() => { if (live) setChecking(false); });
    return () => { live = false; };
  }, [refresh]);
  const reason = restriction(runtime, mode);
  const create = async () => {
    if (busy || pending.current || checking || reason) return;
    pending.current = true;
    setBusy(true);
    setError("");
    try {
      const current = await readRuntime();
      if (!pending.current) return;
      setRuntime(current);
      if (restriction(current, mode)) return;
      key.current ??= crypto.randomUUID();
      const result = await speechApi.create({ corpus: "ru_drama_ipa", drama_ipa_mode: mode,
        name: t("speech.corpusSets.ru_drama_ipa"), key: key.current });
      if (!pending.current) return;
      if (!result?.project_id?.trim() || result.project?.settings?.drama_ipa_mode !== mode)
        throw new Error(t("fk054.invalid"));
      key.current = null;
      onOpen(result.project_id);
    } catch (e) {
      if (pending.current) setError(errorText(e));
    } finally {
      if (pending.current) {
        pending.current = false;
        setBusy(false);
        submit.current?.focus();
      }
    }
  };
  return <div className="space-y-2">
    <label className="block">{t("fk054.mode")}
      <select value={mode} disabled={busy} aria-describedby={hint} className="ml-2 rounded border p-1"
        onChange={event => { setMode(event.target.value as DramaMode); key.current = null; setError(""); }}>
        {(["plain", "ipa", "compat"] as const).map(value =>
          <option key={value} value={value}>{t(`fk054.${value}`)}</option>)}
      </select>
    </label>
    <p id={hint}>{t("fk054.platform")} <button type="button" className="underline" onClick={() => openSettings("models:drama3")}>
      {!checking && reason ? t("uxsources.install") : t("speech.openModels")}
    </button></p>
    {!checking && reason && !error && <p role="status" className="wrap-anywhere">
      {t("fk054.unavailable", { reason: t(reason === "drama_ipa_symbol_missing" ? "uxsources.ipa" : "uxsources.runtime") })}
    </p>}
    {error && <p role="alert">{error}</p>}
    <button type="button" disabled={busy || checking} className="underline mr-3"
      onClick={() => { setRuntime(null); setChecking(true); setError(""); setRefresh(n => n + 1); }}>{t("url.retry")}</button>
    <button type="button" ref={submit} disabled={checking || !!reason} aria-disabled={busy} aria-describedby={hint}
      className="rounded border p-2 disabled:opacity-40 aria-disabled:opacity-40" onClick={() => void create()}>{t("speech.corpus")}</button>
  </div>;
}
