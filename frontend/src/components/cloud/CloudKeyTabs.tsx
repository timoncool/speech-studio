import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { Check, TriangleAlert } from "lucide-react";
import { api, ApiError, postCoded, type HfSettings } from "../../lib/api";
import { cloudApi, type KeyState } from "../../lib/cloud";
import { GoogleKey } from "../GoogleTts";
import Hint from "../Hint";
import CloudProviders, { KeyEditor, type EditorProps } from "./CloudProviders";

const providers = ["openrouter", "google", "fal", "runware"] as const;
type Provider = typeof providers[number] | "huggingface";
type KeyCheck = "valid" | "rejected" | "unknown" | "missing";
type Entry = {
  state?: KeyState;
  draft?: string;
  check?: KeyCheck | "pending";
  phase: "ready" | "checking" | "removing" | "removed";
  errorKey?: "loadError" | "rejected" | "verifyError" | "saveError" | "removeError" | "environment";
  balance?: number | null;
};

type TabsProps = {
  onSaved: () => void;
  keyRequest?: number;
  children?: ReactNode;
  keysOnly?: boolean;
};
export default function CloudKeyTabs(props:TabsProps){
  return <KeyPanel {...props}/>;
}

export function HuggingFaceToken({mirror}:{mirror:string}){
  return <KeyPanel network keysOnly mirror={mirror} onSaved={()=>{}}/>;
}

function KeyPanel({onSaved,keyRequest,children,keysOnly=false,network=false,mirror}:TabsProps & {network?:boolean;mirror?:string}) {
  const { t, i18n } = useTranslation();
  const prefix = useId();
  const [active, setActive] = useState<Provider>(network?"huggingface":"openrouter");
  const [seen, setSeen] = useState(keyRequest);
  if (keyRequest !== seen) {
    setSeen(keyRequest);
    if (keyRequest !== undefined) setActive("openrouter");
  }
  const [entries, setEntries] = useState<Partial<Record<Provider, Entry>>>({});
  const [changing, setChanging] = useState(false);
  const adjust = async (change: () => Promise<HfSettings>) => {
    setChanging(true);
    try {
      const state = await change();
      setEntries(current => ({ ...current, huggingface: { ...current.huggingface, phase: "ready", state, errorKey: undefined } }));
    } catch {
      setEntries(current => ({ ...current, huggingface: { ...current.huggingface, phase: "ready", errorKey: "saveError" } }));
    } finally { setChanging(false); }
  };
  const pending = useRef(new Set<Provider>());
  useEffect(() => {
    let live = true;
    const loaded = (id: Provider, state?: KeyState) => {
      if (!live) return;
      const entry: Entry = state ? { state, phase: "ready", check: state.configured && id !== "huggingface" && !keysOnly ? "pending" : undefined }
        : { phase: "ready", errorKey: "loadError" };
      setEntries(current => ({ ...current, [id]: entry }));
      if (!state?.configured || keysOnly || id === "huggingface") return;
      const finish = (check: KeyCheck) => {
        if (!live) return;
        setEntries(current => {
          const latest = current[id];
          // A successful write replaces the state object even if its metadata is identical.
          if (latest?.state !== state) return current;
          return { ...current, [id]: { ...latest, check } };
        });
      };
      postCoded<{ status: KeyCheck }>(`/cloud/keys/${id}/check`, {}).then(
        result => finish(result.status), () => finish("unknown"),
      );
    };
    if(network){
      api.hfSettings().then(state => {
        if(live) setEntries(current=>({...current,huggingface:{...current.huggingface,state,phase:"ready"}}));
      },()=>loaded("huggingface"));
      return ()=>{live=false;};
    }
    api.openrouterSettings().then(state => loaded("openrouter", state), () => loaded("openrouter"));

    api.googleSettings().then(state => loaded("google", state), () => loaded("google"));
    cloudApi.keys().then(keys => {
      loaded("fal", keys.fal);
      loaded("runware", keys.runware);
    }, () => {
      loaded("fal");
      loaded("runware");
    });
    return () => { live = false; };
  }, [keysOnly,network,mirror]);

  const status = (id: Provider) => {
    const { phase, state, check, errorKey } = entries[id] ?? {};
    if (!state) return errorKey ? "error" : "loading";
    if (check === "valid") return "verified";
    if (check === "rejected") return "revoked";
    if (phase === "checking" || phase === "removing") return phase;
    if (check === "pending") return "checking";
    if (check === "missing") return "empty";
    if (state?.source === "environment") return "environment";
    return state?.configured ? "saved" : "empty";
  };
  const entry = entries[active];
  const state = entry?.state;
  const actionPhase = entry?.phase === "checking" || entry?.phase === "removing" ? entry.phase : undefined;
  const name = t(`cloudTabs.${active}`);
  const run: EditorProps["run"] = async (action, removing) => {
    if (!state || pending.current.has(active)) return false;
    pending.current.add(active);
    const update = (next: Entry) => setEntries(current => ({ ...current, [active]: next }));
    const edit = (phase: Entry["phase"], errorKey?: Entry["errorKey"]) => setEntries(current => ({
      ...current, [active]: { ...current[active], phase, errorKey },
    }));
    edit(removing ? "removing" : "checking");
    try {
      const result = await action();
      if (result.state.source === "environment") {
        update({ state: result.state, phase: "ready" });
      } else if (result.state.configured === removing) {
        edit("ready", removing ? "removeError" : "saveError");
        return false;
      } else {
        update({ ...result, phase: removing ? "removed" : "ready", check: removing || active === "huggingface" ? undefined : "valid" });
      }
      if (active === "openrouter" || active === "google") onSaved();
      return true;
    } catch (error) {
      // Provider diagnostics can echo credentials. Only translate known codes.
      const code = error instanceof ApiError ? error.code : null;
      if (code === "environment_key") {
        update({ state: { ...state, configured: true, source: "environment" }, phase: "ready", errorKey: "environment" });
        onSaved();
        return true;
      }
      edit("ready", removing ? "removeError"
        : code === "key_rejected" || code === "key_refused" ? "rejected"
        : code === "verify_failed" || code === "key_check_failed" ? "verifyError" : "saveError");
      return false;
    } finally {
      pending.current.delete(active);
    }
  };
  const editor = {
    name, busy: !!actionPhase, run, draft: entry?.draft ?? "",
    setDraft: (draft: string) => setEntries(current => {
      const latest = current[active];
      if (!latest?.state || latest.state.source === "environment" ||
          latest.phase === "checking" || latest.phase === "removing") return current;
      return { ...current, [active]: {
        ...latest, draft, phase: "ready",
        errorKey: latest.errorKey === "removeError" ? latest.errorKey : undefined,
      } };
    }),
  };
  const hf = active === "huggingface" ? state as HfSettings | undefined : undefined;
  const hfStatus = !entry?.state ? t(entry?.errorKey?"cloudTabs.error":"cloudTabs.loading")
    : actionPhase ? t(actionPhase==="checking"?"cloudTabs.hfSaving":"cloudTabs.removing")
    : entry.phase==="removed" ? t("cloudTabs.hfRemoved")
    : hf?.source==="environment" ? t("cloudTabs.environment")
    : t(hf?.configured?"cloudTabs.hfSaved":"cloudTabs.hfEmpty");
  const hint = active === "huggingface" ? t("cloudTabs.hfHint") : active === "openrouter" ? t("secrets.orHint") : active === "google" ? t("google.keyHint") : t("cloud2.providersHint");
  return (
    <div className="space-y-3 wrap-anywhere">
      {!network && <div role="tablist" aria-label={t(keysOnly ? "startPlan.keys" : "cloud2.providersTitle")} className="grid grid-cols-[repeat(auto-fit,minmax(min(100%,5.75rem),1fr))] gap-1.5">
        {providers.map((id, index) => {
          const selected = id === active;
          const label = t(`cloudTabs.${id}`);
          const check = entries[id]?.check;
          const kind = status(id);
          const description = t(`cloudTabs.${kind}`);
          return (
            <button key={id} id={`${prefix}-${id}`} type="button" role="tab" aria-selected={selected}
              aria-controls={prefix} tabIndex={selected ? 0 : -1} title={description} aria-label={`${label}: ${description}`}
              className={`flex items-center justify-center gap-1.5 rounded-md border px-1 py-2 text-xs font-medium focus-visible:outline-2 focus-visible:outline-[var(--color-accent)] ${selected
                ? "border-[var(--color-accent)] bg-[var(--color-accent)]/10"
                : "border-[var(--color-border)] text-[var(--color-muted)] hover:text-[var(--color-text)]"}`}
              onClick={() => setActive(id)}
              onKeyDown={event => {
                const count = providers.length;
                const next = { ArrowLeft: (index + count - 1) % count, ArrowRight: (index + 1) % count,
                  Home: 0, End: count - 1 }[event.key];
                if (next === undefined) return;
                event.preventDefault();
                setActive(providers[next]);
                document.getElementById(`${prefix}-${providers[next]}`)?.focus();
              }}>
              {label}
              {check === "valid" && <Check size={13} aria-hidden className="shrink-0 text-[var(--color-good)]" />}
              {check === "rejected" &&
                <TriangleAlert size={13} aria-hidden className="shrink-0 text-[var(--color-bad)]" />}
            </button>
          );
        })}
      </div>}
      <div role={network?"group":"tabpanel"} id={prefix} aria-label={network?name:undefined} aria-labelledby={network?undefined:`${prefix}-${active}`} className="space-y-2">
        <div key={active} className="grid grid-cols-[minmax(0,1fr)_auto] gap-2 rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)] p-3">
          <div className="col-span-2 flex flex-wrap items-center gap-2">
            <h3 className="text-[13px] font-semibold">{name}</h3>
            {!network && <Hint text={hint} />}
            <span role="status" className={`text-xs ${entry?.check === "rejected" ? "text-[var(--color-bad)]" : "text-[var(--color-muted)]"}`}>{network ? hfStatus : t(`cloudTabs.${actionPhase ?? status(active)}`)}</span>
          </div>
          {state && <div key={state.source} className="col-span-2" data-settings-part={active === "openrouter" ? "key" : undefined}>
            {active === "huggingface" && hf ? <div className="space-y-3 text-xs">
              <p>{t("cloudTabs.hfHint")}</p>
              <KeyEditor {...editor} token busy={changing || !!actionPhase} state={hf} saveLabel={t("cloudTabs.hfSave")}
                save={async value => ({ state: await api.saveHfKey(value) })} remove={api.deleteHfKey} />
              {(hf.mirror_active || hf.mirror_allowed) && <label className="flex items-center gap-2">
                <input type="checkbox" checked={hf.mirror_allowed} disabled={!hf.configured || changing || !!actionPhase}
                  onChange={e => { const allow = e.target.checked; void adjust(() => api.allowHfMirror(allow)); }} />
                {t("cloudTabs.hfAllow")}
              </label>}
            </div> : active === "google" ? <GoogleKey {...editor} state={state} /> : active === "openrouter"
              ? <KeyEditor {...editor} state={state} save={async value => ({ state: await api.saveOpenrouterKey(value) })} remove={api.deleteOpenrouterKey} />
              : active === "huggingface" ? null : <KeyEditor {...editor} state={state} save={value => cloudApi.setKey(active, value)} remove={() => cloudApi.deleteKey(active)} />}
          </div>}
          {entry?.errorKey && <p role="alert" className="col-span-2 text-xs text-[var(--color-bad)]">
            {network ? t(entry.errorKey==="rejected"?"cloudTabs.hfInvalid":entry.errorKey==="removeError"?"cloudTabs.hfRemoveError":entry.errorKey==="loadError"?"cloudTabs.hfLoadError":entry.errorKey==="environment"?"cloudTabs.environment":"cloudTabs.hfSaveError") : entry.errorKey === "environment" ? t("secrets.orEnvLocked", { name: state?.environment_variable }) : t(`cloudTabs.${entry.errorKey}`)}
          </p>}
          {!network && entry?.phase === "removed" && <p role="status" className="text-xs">{t("cloudTabs.removed")}</p>}
          {entry?.balance != null && <p role="status" className="text-xs">{t("cloud2.keyOkBalance", {
            balance: entry.balance.toLocaleString(i18n.language, { style: "currency", currency: "USD", maximumFractionDigits: 4 }),
          })}</p>}
        </div>
        <div hidden={active !== "openrouter"} className="space-y-2">{children}</div>
      </div>
      {!keysOnly && <CloudProviders />}
    </div>
  );
}
