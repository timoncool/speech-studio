import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Eye, EyeOff, Loader2, Trash2 } from "lucide-react";
import { api } from "../../lib/api";
import { cloudApi, type KeyState, type Spend } from "../../lib/cloud";
import Hint from "../Hint";

const focus = "focus-visible:outline-2 focus-visible:outline-[var(--color-accent)]";
const secondary = `rounded-md border border-[var(--color-border)] px-2 hover:border-[var(--color-accent)] disabled:opacity-50 ${focus}`;

export type EditorProps = {
  name: string;
  state: KeyState;
  busy: boolean;
  draft: string;
  setDraft: (value: string) => void;
  run: (action: () => Promise<{ state: KeyState; balance?: number | null }>, removing: boolean) => Promise<boolean>;
};

export function KeyEditor({ name, state, busy, draft, setDraft, run, save, remove, saveLabel, token=false }: EditorProps & {
  token?: boolean;
  saveLabel?: string;
  save: (value: string) => Promise<{ state: KeyState; balance?: number | null }>;
  remove: () => Promise<KeyState>;
}) {
  const { t } = useTranslation();
  const [show, setShow] = useState(false);
  const locked = state.source === "environment";
  const submit = async (removing: boolean) => {
    if (busy || locked || (removing ? state.source !== "local_store" : !draft.trim())) return;
    setShow(false);
    await run(removing ? async () => ({ state: await remove() }) : () => save(draft.trim()), removing);
  };
  return (
    <div className="flex flex-wrap gap-2 text-xs">
      <div className="relative min-w-0 flex-1 basis-40">
        <input type={show ? "text" : "password"} data-mcp-secret autoComplete="off" spellCheck={false}
          value={draft} disabled={locked || busy} onChange={event => setDraft(event.target.value)}
          onKeyDown={event => {
            if (event.key !== "Enter" || event.nativeEvent.isComposing) return;
            event.preventDefault();
            if (!event.repeat) void submit(false);
          }}
          aria-label={token?t("cloudTabs.hfToken"):t("cloud2.keyFor", { name })}
          placeholder={token ? (locked ? state.environment_variable : t("cloudTabs.hfToken")) : locked ? t("cloud2.keyFromEnv", { name: state.environment_variable }) : t("cloud2.keyPlaceholder")}
          className={`mono w-full rounded-md border border-[var(--color-border)] bg-[var(--color-surface)] py-2 pl-2 pr-9 ${focus}`} />
        <button type="button" disabled={locked || busy} aria-label={t(show ? "secrets.hide" : "secrets.show")}
          aria-pressed={show} onClick={() => setShow(!show)}
          className={`absolute inset-y-0 right-0 rounded-md px-2 text-[var(--color-muted)] hover:text-[var(--color-text)] ${focus}`}>
          {show ? <EyeOff size={15} /> : <Eye size={15} />}
        </button>
      </div>
      <button type="button" disabled={locked || busy || !draft.trim()} onClick={() => void submit(false)}
        className={`rounded-md bg-[var(--color-accent)] px-3 py-2 font-medium text-[var(--color-on-accent)] disabled:opacity-40 ${focus}`}>
        {saveLabel ?? t("cloud2.keyCheck")}
      </button>
      {state.configured && state.source === "local_store" &&
        <button type="button" disabled={busy} onClick={() => void submit(true)} className={secondary}
          aria-label={token?t("cloudTabs.hfRemove"):t("cloud2.keyRemove", { name })} title={token?t("cloudTabs.hfRemove"):t("cloud2.keyRemove", { name })}><Trash2 size={15} /></button>}
    </div>
  );
}

export default function CloudProviders() {
  const { t, i18n } = useTranslation();
  const [spend, setSpend] = useState<Spend | null>(null);
  const [limit, setLimit] = useState("");
  const [saving, setSaving] = useState(true);
  const [error, setError] = useState(false);
  const money = (usd: number) => usd.toLocaleString(i18n.language, { style: "currency", currency: "USD", maximumFractionDigits: 4 });
  const showSpend = (current: Spend) => {
    setSpend(current);
    setLimit(current.daily_limit_usd ? String(current.daily_limit_usd) : "");
    setSaving(false);
  };
  const showError = () => {
    setError(true);
    setSaving(false);
  };
  const refresh = async (value?: string) => {
    setSaving(true);
    setError(false);
    try {
      if (value !== undefined) await api.setSelection("cloud_daily_limit_usd", value.trim() || "0");
      showSpend(await cloudApi.spend());
    } catch {
      showError();
    }
  };
  useEffect(() => {
    let live = true;
    void cloudApi.spend().then(
      current => { if (live) showSpend(current); },
      () => { if (live) showError(); },
    );
    return () => { live = false; };
  }, []);
  return (
    <section className="space-y-2 rounded-lg border border-[var(--color-border)] p-3">
      <h3 className="text-[13px] font-semibold">{t("cloud2.spendTitle")}</h3>
      {spend && <>
        <p className="text-xs tabnum">{t("cloud2.spendTotals", { total: money(spend.total), today: money(spend.today) })}{spend.unpriced ? ` · ${t("cloud2.spendUnpriced", { n: spend.unpriced.toLocaleString(i18n.language) })}` : ""}</p>
        <ul className="text-[11px] text-[var(--color-muted)] tabnum space-y-0.5">
          {spend.providers.map(g => <li key={g.key}>{g.key}: {money(g.usd)} · {t("cloud2.runs", { n: g.runs.toLocaleString(i18n.language) })}</li>)}
        </ul>
        <div className="flex flex-wrap items-center gap-2 text-xs">
          <label className="flex items-center gap-2">
            {t("cloud2.limit")}
            <input type="number" min={0} max={10000} step="0.5" disabled={saving} value={limit}
              onChange={event => setLimit(event.target.value)} onBlur={() => refresh(limit)}
              className={`w-24 rounded-md border border-[var(--color-border)] bg-[var(--color-surface-2)] px-2 py-1 ${focus}`} />
          </label>
          <Hint text={t("cloud2.limitHint")} />
        </div>
      </>}
      {saving && <Loader2 size={14} className="animate-spin" />}
      {error && <p role="alert" className="text-xs text-[var(--color-bad)]">{t("cloudTabs.spendError")}{" "}
        <button className={secondary} onClick={() => refresh(spend ? limit : undefined)}>{t("url.retry")}</button>
      </p>}
    </section>
  );
}
