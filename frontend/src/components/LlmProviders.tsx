import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Eye, EyeOff, RefreshCw, Trash2 } from "lucide-react";
import { api, llmProviderOf, slot, type LlmProviderKind, type McpStatus, type Selection } from "../lib/api";
import { assistantChanged, DEFAULT_SERVER_URL, loadFailure, validServerUrl } from "../lib/chat";
import OpenRouterModelSelect from "./OpenRouterModelSelect";
import Hint from "./Hint";

const errorText = (e: unknown) => (e instanceof Error ? e.message : String(e));
const rowCls = "px-2.5 py-2 rounded-lg bg-[var(--color-surface-2)] border border-[var(--color-border)]";
const fieldCls = "grow basis-36 min-w-0 px-2 py-1 rounded-md bg-[var(--color-surface)] border border-[var(--color-border)] text-[12px] mono focus:border-[var(--color-accent)] outline-none disabled:opacity-60";
const selectCls = "w-full bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[11px] mono focus:border-[var(--color-accent)] focus:outline-none";
const tabCls = (on: boolean) =>
  `grow basis-24 min-w-0 px-2 py-1.5 rounded-md text-[12px] font-medium border transition-colors ${on ? "border-[var(--color-accent)] bg-[color-mix(in_oklab,var(--color-accent)_14%,transparent)] text-[var(--color-text)]" : "border-[var(--color-border)] text-[var(--color-muted)] hover:text-[var(--color-text)]"} disabled:opacity-40`;

function ServerKey({ url, onChanged }: { url: string; onChanged: () => void }) {
  const { t } = useTranslation();
  const [configured, setConfigured] = useState<boolean | null>(null);
  const [key, setKey] = useState("");
  const [show, setShow] = useState(false);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [retry, setRetry] = useState(0);
  useEffect(() => {
    let active = true;
    api.serverKey(url).then(s => {
      if (!active) return;
      setConfigured(s.configured);
      setMsg(null);
    }, error => {
      if (!active) return;
      loadFailure(error, "server", "server.key");
      setMsg({ ok: false, text: t("assistantProvider.keyFailed") });
    });
    return () => { active = false; };
  }, [t, url, retry]);
  const run = async (action: () => Promise<{ configured: boolean }>, done: string) => {
    setBusy(true); setMsg(null);
    try {
      setConfigured((await action()).configured);
      setKey(""); setShow(false); setMsg({ ok: true, text: done });
      onChanged();
    } catch { setMsg({ ok: false, text: t("assistantProvider.saveFailed") }); }
    setBusy(false);
  };
  return (
    <div>
      <div className="text-[11px] text-[var(--color-muted)] mb-0.5">{t("providers.serverKey")}</div>
      <div className="flex flex-wrap gap-2">
        <input type={show ? "text" : "password"} data-mcp-secret value={key} onChange={(e) => setKey(e.target.value)} disabled={configured === null}
          placeholder={configured ? t("providers.serverKeySaved") : t("providers.serverKeyPlaceholder")} aria-label={t("providers.serverKey")}
          autoComplete="off" spellCheck={false} className={fieldCls} />
        <button onClick={() => setShow((s) => !s)} aria-label={show ? t("secrets.hide") : t("secrets.show")} title={show ? t("secrets.hide") : t("secrets.show")}
          className="px-2 rounded-md border border-[var(--color-border)] text-[var(--color-muted)] hover:text-[var(--color-text)]">{show ? <EyeOff size={13} /> : <Eye size={13} />}</button>
        <button onClick={() => run(() => api.saveServerKey(key.trim(), url), t("providers.serverKeyStored"))} disabled={busy || !key.trim()}
          className="px-3 py-1 rounded-md bg-[var(--color-surface)] border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40">{busy ? "…" : t("providers.save")}</button>
        {configured && (
          <button onClick={() => run(() => api.deleteServerKey(url), t("providers.serverKeyRemoved"))} disabled={busy} aria-label={t("providers.serverKeyDelete")} title={t("providers.serverKeyDelete")}
            className="px-2 rounded-md border border-[var(--color-border)] text-[var(--color-muted)] hover:text-[var(--color-warn)] disabled:opacity-40"><Trash2 size={13} /></button>
        )}
      </div>
      {msg && <div className={`text-[11px] mt-1 ${msg.ok ? "text-[var(--color-accent)]" : "text-[var(--color-warn)]"}`}>{msg.text}</div>}
      {msg && configured === null && <button onClick={() => setRetry(n => n + 1)}>{t("assistantProvider.retry")}</button>}
    </div>
  );
}

export function ServerSettings({ url, onSaved, director }: {
  url: string; onSaved: (url: string) => void;
  director?: { model: string; select: (id: string) => void; sharedWithAssistant: boolean };
}) {
  const { t } = useTranslation();
  const [draft, setDraft] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [failed, setFailed] = useState(false);
  const [models, setModels] = useState<string[] | null>(null);
  const [unavailable, setUnavailable] = useState(false);
  const [reload, setReload] = useState(0);
  const valid = validServerUrl(url);
  const sharedWithAssistant = !director || director.sharedWithAssistant;
  const refresh = () => {
    setModels(null);
    setReload(n => n + 1);
  };
  useEffect(() => {
    if (!valid) return;
    let active = true;
    api.serverModels(url).then(result => {
      if (!active) return;
      setModels(result.models);
      setUnavailable(false);
    }, error => {
      if (!active) return;
      loadFailure(error, "server", "server.models");
      setUnavailable(true);
    });
    return () => { active = false; };
  }, [url, valid, reload]);

  const commitUrl = async () => {
    if (draft === null || saving) return;
    const next = draft.trim();
    if (!next || next === url) {
      setDraft(null);
      setFailed(false);
      return;
    }
    if (!validServerUrl(next)) { setFailed(true); return; }
    setSaving(true);
    try {
      await api.setSelection("srv_url", next);
      setDraft(null);
      setFailed(false);
      onSaved(next);
      if (sharedWithAssistant) assistantChanged();
    } catch { setFailed(true); }
    finally { setSaving(false); }
  };

  return (
    <div className={`${rowCls} min-w-0 space-y-2 [overflow-wrap:anywhere]`}>
      {director && (
        <select value={director.model} onChange={e => { if (e.target.value) director.select(e.target.value); }}
          className={selectCls} aria-label={t("providers.pickTranslateModel")}>
          <option value="">{models === null && !unavailable ? t("providers.loadingModels") : t("providers.pickTranslateModel")}</option>
          {director.model && !models?.includes(director.model) && <option value={director.model}>{t("providers.modelMissing", { id: director.model })}</option>}
          {models?.map(m => <option key={m} value={m}>{m}</option>)}
        </select>
      )}
      {director && <div className="text-[12px] font-medium">{t("providers.serverTitle")}</div>}
      <div className="mono text-[10px] text-[var(--color-muted)] leading-snug">{t(director ? "providers.serverHint" : "assistantProvider.serverNote")}</div>
      <div>
        <div className="text-[11px] text-[var(--color-muted)] mb-0.5">{t("providers.serverUrl")}</div>
        <div className="flex flex-wrap gap-2">
          <input value={draft ?? (valid ? url : "")} disabled={saving} onChange={e => setDraft(e.target.value)} onBlur={commitUrl}
            onKeyDown={e => { if (e.key === "Enter") { e.preventDefault(); e.currentTarget.blur(); } }}
            placeholder={t("providers.serverUrlPlaceholder")} aria-label={t("providers.serverUrl")} autoComplete="off" spellCheck={false} className={fieldCls} />
          <button onClick={refresh} disabled={saving || !valid} title={t("providers.refreshModels")} aria-label={t("providers.refreshModels")}
            className="px-2 rounded-md border border-[var(--color-border)] text-[var(--color-muted)] hover:text-[var(--color-text)]"><RefreshCw size={13} /></button>
        </div>
        {failed && <p role="alert">{t("assistantProvider.saveFailed")}</p>}
        <div className="text-[11px] mt-1 text-[var(--color-muted)]">
          {unavailable || !valid ? <span role="alert">{t("assistantProvider.serverFailed")}</span>
            : models === null ? t("providers.loadingModels")
            : models.length === 0 ? t("providers.serverNoModels")
            : t("providers.serverModelCount", { count: models.length })}
        </div>
      </div>
      {valid && draft === null && <ServerKey url={url} onChanged={() => {
        refresh();
        if (sharedWithAssistant) assistantChanged();
      }} />}
      {director && <div className="mono text-[10px] text-[var(--color-muted)] leading-snug">{t("providers.serverQuality")}</div>}
    </div>
  );
}

// Провайдер помощника по сценарию: своя Gemma, локальный OpenAI-совместимый сервер (Ollama, LM Studio, vLLM),
// OpenRouter или подключённый по MCP агент. Модель сервера — только из его /v1/models.
export default function LlmProviders({ selection, hasOrKey, onChanged }: {
  selection: Selection | undefined; hasOrKey: boolean; onChanged: () => void;
}) {
  const { t } = useTranslation();
  const [err, setErr] = useState<string | null>(null);
  const sel = (k: string) => slot(selection, k) ?? "";
  const set = (k: string, v: string): Promise<boolean> =>
    api.setSelection(k, v).then(
      () => { setErr(null); onChanged(); return true; },
      (e: unknown) => { setErr(t("providers.saveFailed", { detail: errorText(e) })); return false; },
    );
  const savedUrl = sel("srv_url") || DEFAULT_SERVER_URL;
  const provider = llmProviderOf(selection, "llm");
  const usesServer = provider === "server";

  const [agent, setAgent] = useState<McpStatus | null>(null);
  const [agentErr, setAgentErr] = useState(false);
  const [agentRetry, setAgentRetry] = useState(0);
  useEffect(() => {
    if (provider !== "agent") return;
    let alive = true;
    let pending = false;
    const look = async () => {
      if (pending) return;
      pending = true;
      try {
        const status = await api.mcpStatus();
        if (alive) { setAgent(status); setAgentErr(false); }
      } catch (error) {
        if (!alive) return;
        loadFailure(error, "agent", "mcp.status");
        setAgentErr(true);
      } finally { pending = false; }
    };
    void look();
    const timer = window.setInterval(look, 5000);
    return () => { alive = false; window.clearInterval(timer); };
  }, [provider, agentRetry]);

  const tabs: { id: LlmProviderKind; label: string; disabled?: boolean; title?: string }[] = [
    { id: "local", label: t("providers.localGemma") },
    { id: "server", label: t("providers.server") },
    { id: "openrouter", label: "OpenRouter", disabled: !hasOrKey, title: hasOrKey ? "" : t("providers.needKey") },
    { id: "agent", label: t("providers.agent") },
  ];

  return (
    <div className="min-w-0 max-w-full space-y-1.5 [overflow-wrap:anywhere]">
      <div className={`${rowCls} space-y-1.5`}>
        <div className="flex items-baseline gap-2">
          <span className="text-[12px] font-medium">{t("providers.translate")} <Hint text={t("hint.assistantLlm")} /></span>
        </div>
        <div className="flex flex-wrap gap-1">
          {tabs.map((tab) => (
            <button key={tab.id} disabled={tab.disabled} title={tab.title} className={tabCls(provider === tab.id)}
              onClick={() => { if (provider !== tab.id) set("llm_provider", tab.id); }}>{tab.label}</button>
          ))}
        </div>
        {provider === "agent" && (
          <div className="space-y-1">
            <div className="mono text-[10px] text-[var(--color-muted)] leading-snug">{t("providers.agentHint")}</div>
            <div className={`text-[11px] ${agentErr || (agent && !agent.agent_connected) ? "text-[var(--color-warn)]" : "text-[var(--color-accent)]"}`}>
              {agentErr ? <span role="alert">{t("assistantProvider.agentFailed")}{" "}
                <button onClick={() => setAgentRetry(n => n + 1)}>{t("assistantProvider.retry")}</button>
              </span>
                : agent === null ? "…"
                : agent.agent_connected ? t("providers.agentConnected", { seconds: agent.agent_seconds_ago ?? 0 })
                : t("providers.agentMissing")}
            </div>
          </div>
        )}
        {provider === "openrouter" && (
          <OpenRouterModelSelect kind="llm" value={sel("or_llm")}
            onChange={(id) => { if (id) set("or_llm", id); }}
            placeholder={t("providers.pickTranslateModel")} />
        )}
      </div>
      {usesServer && (
        <ServerSettings key={savedUrl} url={savedUrl} onSaved={onChanged}
          director={{ model: sel("srv_llm"), select: id => void set("srv_llm", id), sharedWithAssistant: selection?.assistant === "server" }} />
      )}
      {err && <div className="text-[11px] text-[var(--color-warn)]">{err}</div>}
    </div>
  );
}
