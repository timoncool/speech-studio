import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, slot, type McpStatus, type Selection } from "../lib/api";
import { assistantChanged, DEFAULT_SERVER_URL, loadFailure, type Provider } from "../lib/chat";
import { ServerSettings } from "./LlmProviders";

import McpProfiles from "./McpProfiles";

function AssistantChoice() {
  const { t } = useTranslation();
  const [selection, setSelection] = useState<Selection | null>(null);
  const [failed, setFailed] = useState(false);
  const [saving, setSaving] = useState(false);
  const [retry, setRetry] = useState(0);
  useEffect(() => {
    let active = true;
    api.capabilities().then(c => {
      if (!active) return;
      setSelection(c.selection ?? {});
      setFailed(false);
    }, error => {
      if (!active) return;
      loadFailure(error, "unknown", "assistant.settings");
      setFailed(true);
    });
    return () => { active = false; };
  }, [retry]);
  const choose = async (value: Provider) => {
    setSaving(true);
    try {
      const saved = await api.setSelection("assistant", value);
      setSelection(current => ({ ...current, ...saved, assistant: value }));
      setFailed(false);
      assistantChanged();
    } catch { setFailed(true); }
    finally { setSaving(false); }
  };
  const who = selection && (selection.assistant || "openrouter");
  const url = slot(selection ?? undefined, "srv_url") || DEFAULT_SERVER_URL;
  return (
    <fieldset className="min-w-0 px-2.5 py-2 rounded-lg bg-[var(--color-surface-2)] border border-[var(--color-border)] space-y-1.5">
      <legend className="px-1 text-[12px] font-semibold">{t("chat.who")}</legend>
      {(["openrouter", "agent", "server"] as const).map((value) => (
        <label key={value} className="flex items-start gap-2 text-[12px] cursor-pointer">
          <input type="radio" name="assistant" value={value} checked={who === value} disabled={!selection || saving} onChange={() => choose(value)} className="mt-0.5 accent-[var(--color-accent)]" />
          <span>{t(value === "server" ? "assistantProvider.server" : value === "agent" ? "chat.whoAgent" : "chat.whoModel")}
            <span className="block text-[11px] text-[var(--color-muted)]">{t(value === "server" ? "assistantProvider.shared" : value === "agent" ? "chat.whoAgentHint" : "chat.whoModelHint")}</span>
          </span>
        </label>
      ))}
      {failed && <p role="alert" className="text-[11px] text-[var(--color-warn)]">
        {t(selection ? "assistantProvider.saveFailed" : "assistantProvider.unknownFailed")}
        {!selection && <button onClick={() => setRetry(n => n + 1)}>{t("assistantProvider.retry")}</button>}
      </p>}
      {who === "server" && <ServerSettings key={url} url={url} onSaved={srv_url => setSelection(current => ({ ...current, srv_url }))} />}
    </fieldset>
  );
}

export default function AgentPanel() {
  const { t } = useTranslation();
  const [status, setStatus] = useState<McpStatus | null>(null);
  const [failed, setFailed] = useState(false);
  const [retry, setRetry] = useState(0);

  useEffect(() => {
    let alive = true;
    let pending = false;
    const load = async () => {
      if (pending) return;
      pending = true;
      try {
        const body = await api.mcpStatus();
        if (!alive) return;
        setStatus(body); setFailed(false);
      } catch (error) {
        if (!alive) return;
        loadFailure(error, "agent", "mcp.status");
        setStatus(null); setFailed(true);
      } finally { pending = false; }
    };
    void load();
    const timer = window.setInterval(() => void load(), 3000);
    return () => { alive = false; window.clearInterval(timer); };
  }, [retry]);

  const dot = (on: boolean) => <span className={`w-1.5 h-1.5 rounded-full shrink-0 ${on ? "bg-[var(--color-accent)]" : "bg-[var(--color-muted)]"}`} />;

  return (
    <div className="max-w-2xl space-y-3">
      <div className="px-2.5 py-2 rounded-lg bg-[var(--color-surface-2)] border border-[var(--color-border)] space-y-2.5">
        <p className="text-[12px] leading-5 text-[var(--color-text)]">{t("agent.intro")}</p>
        <div className="space-y-0.5">
          <p className="text-[11px] font-semibold">{t("agent.stepsTitle")}</p>
          <ol className="text-[11px] leading-4 text-[var(--color-muted)] list-decimal pl-4 space-y-0.5">
            <li>{t("agent.step1")}</li>
            <li>{t("mcpProfiles.connect")}</li>
            <li>{t("agent.step3")}</li>
          </ol>
        </div>
        <div className="space-y-1 text-[11px]">
          {status && <div className="flex items-center gap-2">
            {dot(Boolean(status?.agent_connected))}
            {status?.agent_last_call
              ? t("agent.lastCall", { call: status.agent_last_call, seconds: status.agent_seconds_ago ?? 0 })
              : t("agent.none")}
          </div>}
          {status?.window_open !== undefined && (
            <div className="flex items-center gap-2">
              {dot(status.window_open)}
              {status.window_open ? t("agent.windowOn") : t("agent.windowOff")}
            </div>
          )}
          {failed && <div role="alert" className="text-[var(--color-warn)]">{t("assistantProvider.agentFailed")}{" "}
            <button onClick={() => setRetry(n => n + 1)}>{t("assistantProvider.retry")}</button>
          </div>}
        </div>
        <McpProfiles />
      </div>
      <AssistantChoice />
    </div>
  );
}
