import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, type McpStatus } from "../lib/api";
import { errorText } from "../lib/voices";
import { ASSISTANT_CHANGED } from "../lib/chat";

import McpProfiles from "./McpProfiles";

/** Who answers in the Assistant panel: a model on the OpenRouter key, or the connected agent (nothing is paid). */
function AssistantChoice() {
  const { t } = useTranslation();
  const [who, setWho] = useState<"openrouter" | "agent" | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  useEffect(() => {
    api.capabilities().then((c) => setWho(c.selection?.assistant === "agent" ? "agent" : "openrouter"), (e: unknown) => setFailed(errorText(e)));
  }, []);
  const choose = (value: "openrouter" | "agent") => {
    api.setSelection("assistant", value).then(() => { setWho(value); setFailed(null); window.dispatchEvent(new Event(ASSISTANT_CHANGED)); }, (e: unknown) => setFailed(errorText(e)));
  };
  return (
    <fieldset className="px-2.5 py-2 rounded-lg bg-[var(--color-surface-2)] border border-[var(--color-border)] space-y-1.5">
      <legend className="px-1 text-[12px] font-semibold">{t("chat.who")}</legend>
      {(["openrouter", "agent"] as const).map((value) => (
        <label key={value} className="flex items-start gap-2 text-[12px] cursor-pointer">
          <input type="radio" name="assistant" checked={who === value} disabled={who === null} onChange={() => choose(value)} className="mt-0.5 accent-[var(--color-accent)]" />
          <span>{t(value === "agent" ? "chat.whoAgent" : "chat.whoModel")}{" "}<span className="block text-[11px] text-[var(--color-muted)]">{t(value === "agent" ? "chat.whoAgentHint" : "chat.whoModelHint")}</span></span>
        </label>
      ))}
      {failed && <p role="alert" className="text-[11px] text-[var(--color-warn)]">{failed}</p>}
    </fieldset>
  );
}

export default function AgentPanel() {
  const { t } = useTranslation();
  const [status, setStatus] = useState<McpStatus | null>(null);
  const [failed, setFailed] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    const load = () =>
      api.mcpStatus()
        .then((body) => { if (!alive) return; setStatus(body); setFailed(null); })
        .catch((error: Error) => { if (alive) setFailed(error.message); });
    void load();
    const timer = window.setInterval(() => void load(), 3000);
    return () => { alive = false; window.clearInterval(timer); };
  }, []);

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
          <div className="flex items-center gap-2">
            {dot(Boolean(status?.agent_connected))}
            {status?.agent_last_call
              ? t("agent.lastCall", { call: status.agent_last_call, seconds: status.agent_seconds_ago ?? 0 })
              : t("agent.none")}
          </div>
          {status?.window_open !== undefined && (
            <div className="flex items-center gap-2">
              {dot(status.window_open)}
              {status.window_open ? t("agent.windowOn") : t("agent.windowOff")}
            </div>
          )}
          {failed && <div className="text-[var(--color-warn)]">{t("agent.failed")}: {failed}</div>}
        </div>
        <McpProfiles />
      </div>
      <AssistantChoice />
    </div>
  );
}
