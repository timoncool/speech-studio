import { useEffect, useId, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { AppWindow, Archive, ChevronDown, Copy, History, X } from "lucide-react";
import { useEscapeLayer } from "../../lib/escape";
import TalkArchive from "./TalkArchive";
import { named } from "../../lib/a11y";
import { api, type McpStatus } from "../../lib/api";
import { claudeCommand, profileUrl } from "../../lib/mcpProfiles";
import { setTalkPrefs, useTalkPrefs } from "../../lib/talkPrefs";
import Hint, { Tip } from "../Hint";
import RolePicker from "./RolePicker";
import TalkControls from "./TalkControls";
import TalkVisual from "./TalkVisual";
import { useTalk } from "./useTalk";
import { TALK_STYLES, type TalkStyle } from "./visual";

function AgentStatus({ agent }: { agent: McpStatus | null }) {
  const { t } = useTranslation();
  const [checking, setChecking] = useState(!agent);
  if (checking && agent) setChecking(false);
  useEffect(() => {
    if (!checking) return;
    // useTalk returns null both before the first response and on failed polls.
    const timeout = window.setTimeout(() => setChecking(false), 3000);
    return () => window.clearTimeout(timeout);
  }, [checking]);

  const label = !agent ? t(checking ? "r34live.checking" : "r34live.unavailable")
    : !agent.agent_connected ? t("talk.agentOff")
    : agent.agent_name ? t("talk.agentNamed", { name: agent.agent_name }) : t("talk.agentOn");
  return (
    <>
      <span aria-live="polite" className={`ms-auto inline-flex min-w-0 items-center gap-1.5 text-[12px] ${agent?.agent_connected ? "text-[var(--color-good)]" : !agent && !checking ? "text-[var(--color-warn)]" : "text-[var(--color-muted)]"}`}>
        <span className="w-2 h-2 shrink-0 rounded-full bg-current" aria-hidden />
        {label}
      </span>
      {agent && !agent.agent_connected && <ConnectionGuide />}
    </>
  );
}

function ConnectionGuide() {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const trigger = useRef<HTMLButtonElement>(null);
  const id = useId();
  useEscapeLayer(() => {
    setOpen(false);
    trigger.current?.focus();
  }, open, false);
  const address = open ? api.mcpUrl() : null;
  return (
    <>
      <button type="button" ref={trigger} aria-expanded={open} aria-controls={open ? id : undefined}
        onClick={() => setOpen(value => !value)}
        className="inline-flex items-center gap-1 rounded-md border border-[var(--color-border)] px-3 py-2 text-[13px] hover:border-[var(--color-accent)] focus-visible:outline-2 focus-visible:outline-[var(--color-accent)]">
        {t("r34live.connect")}<ChevronDown size={14} aria-hidden className={open ? "rotate-180" : ""} />
      </button>
      {address !== null && <div id={id} className="order-last w-full flex justify-center">
        <ConnectAgent key={address} address={address} />
      </div>}
    </>
  );
}

function ConnectAgent({ address }: { address: string }) {
  const { t } = useTranslation();
  const [result, setResult] = useState<"pending" | "copied" | "failed" | null>(null);
  const copying = useRef(false);
  const match = /^https?:\/\/(?:127\.0\.0\.1|localhost|\[::1\]):([1-9]\d{0,4})\/mcp$/i.exec(address);
  if (!match || Number(match[1]) > 65535 || !address.endsWith("/mcp")) {
    return <p role="alert" className="text-[var(--color-warn)]">{t("talkConnect.invalid")}</p>;
  }
  const command = claudeCommand(profileUrl(address, "live"));
  const copy = async () => {
    if (copying.current) return;
    copying.current = true;
    setResult("pending");
    try {
      await navigator.clipboard.writeText(command);
      setResult("copied");
    } catch {
      setResult("failed");
    } finally {
      copying.current = false;
    }
  };
  return (
    <div className="w-full max-w-xl rounded-xl border border-[var(--color-border)] bg-[var(--color-surface)] p-4 space-y-2 text-[13px]">
      <p className="font-medium">{t("talk.connect")}</p>
      <ol className="list-decimal ps-5 space-y-2">
        <li>{t("talkConnect.terminal")}
          <textarea readOnly value={command} rows={3} aria-label={t("talkConnect.command")}
            onFocus={event => event.currentTarget.select()}
            className="block w-full my-2 mono text-[12px] bg-[var(--color-surface-2)] rounded-md px-2 py-1.5 break-all" />
          <button type="button" disabled={result === "pending"} onClick={copy}
            className="inline-flex items-center gap-2 p-2 rounded-md border border-[var(--color-border)] hover:border-[var(--color-accent)] disabled:opacity-50">
            <Copy size={14} />{t("talk.copy")}
          </button>
          <span role="status" className="ms-2">{result === "copied" && t("agent.copied")}</span>
          {result === "failed" && <p role="alert" className="text-[var(--color-warn)]">{t("talkConnect.failed")}</p>}
          <p className="text-[var(--color-muted)]">{t("talkConnect.manual")}</p>
          <p>{t("talkConnect.legacy")}</p>
        </li>
        <li>{t("talkConnect.restart")} {t("talk.ask")}</li>
        <li>{t("talkConnect.start", { action: t("talk.micOn") })}</li>
      </ol>
    </div>
  );
}

/** The talk widget: a small bar with no frame and no background, over every other window in the desktop app. */
function openTalkWidget() {
  window.open(`${window.location.origin}/?widget`, "speech-talk-widget", "popup,width=420,height=96");
}

/** A spoken conversation with an agent through the studio: the person's words heard live, the agent's answer said aloud
 * as it writes it, the state of both, and the conversation as text. */
export default function TalkPage() {
  const { t } = useTranslation();
  const [panel, setPanel] = useState<"current" | "archive" | null>(null);
  const [copyError, setCopyError] = useState(false);
  const opener = useRef<HTMLButtonElement | null>(null);
  const close = () => {
    setPanel(null);
    opener.current?.focus();
  };
  useEscapeLayer(close, panel !== null, false);
  const prefs = useTalkPrefs();
  const look: TalkStyle = TALK_STYLES.includes(prefs.style as TalkStyle) ? (prefs.style as TalkStyle) : "aura";
  const talk = useTalk({ fed: false });
  const { state, running, heard, partial, saying, turns, evidence, lastPerson, lastAgent, agent, error, fetching, voiceLoading, loudness } = talk;
  const lastConfirmed = evidence.findLast((item) => item?.prefix)?.prefix;
  const side = "grid place-items-center w-11 h-11 rounded-full border border-[var(--color-border)] bg-[var(--color-surface)] hover:border-[var(--color-accent)]";

  return (
    <main className="flex-1 min-w-0 min-h-0 flex" data-mcp-page={t("talk.title")}>
      <section className="@container flex-1 min-w-0 min-h-0 flex flex-col items-center gap-3 px-2 py-3 md:px-4 md:py-6 overflow-y-auto">
        <div className="flex-1 min-h-24 w-full overflow-y-auto flex flex-col items-center gap-3 wrap-anywhere">
          <header className="w-full max-w-3xl shrink-0 flex flex-wrap items-center gap-2">
            <h1 className="text-[15px] font-semibold">{t("talk.title")} <Hint text={t("talk.hint")} /></h1>
            <RolePicker />
            <label className="flex min-w-0 max-w-full items-center gap-2 text-[12px] @min-[45rem]:hidden">
              {t("talk.style")}
              <select value={look} onChange={(event) => setTalkPrefs({ style: event.target.value })} {...named(t("talk.style"))}
                className="min-w-0 rounded-md border border-[var(--color-border)] bg-[var(--color-surface)] px-2 py-1.5">
                {TALK_STYLES.map((style) => <option key={style} value={style}>{t(`talk.style_${style}`)}</option>)}
              </select>
            </label>
            <div role="radiogroup" aria-label={t("talk.style")} className="hidden @min-[45rem]:flex flex-wrap items-center gap-0.5 rounded-full border border-[var(--color-border)] bg-[var(--color-surface)] p-0.5 text-[12px]">
              {TALK_STYLES.map((s) => (
                <button key={s} role="radio" aria-checked={look === s} onClick={() => setTalkPrefs({ style: s })} className={`rounded-full px-2 py-1 transition-colors ${look === s ? "bg-[var(--color-accent)] text-[var(--color-on-accent)]" : "text-[var(--color-muted)] hover:text-[var(--color-text)]"}`}>
                  {t(`talk.style_${s}`)}
                </button>
              ))}
            </div>
            <AgentStatus agent={agent} />
          </header>

          <div className="shrink-0 my-auto w-full max-w-3xl flex flex-col items-center gap-4">
            <TalkVisual look={look} state={state} level={loudness} bands={talk.bands} token={state === "thinking" ? "--color-accent-2" : "--color-accent"} className={look === "wave" || look === "bars" || look === "matrix" ? "shrink-0 h-[clamp(7rem,26vh,14rem)] w-full max-w-2xl" : "shrink-0 w-[clamp(8rem,34vh,20rem)] max-w-full aspect-square"} />
            <div className="w-full space-y-2 text-center">
              <p className="text-[13px] text-[var(--color-muted)]">{(state === "hearing" && partial) || lastPerson?.text || (!error && state === "listening" ? t("talk.saySomething") : "")}</p>
              {(saying || lastAgent) && <p className="text-[11px] text-[var(--color-muted)]">{t("idea13.written")}</p>}
              <p className="text-[18px] md:text-[20px] leading-snug">{saying ?? lastAgent?.text ?? ""}</p>
            </div>
            {agent?.agent_connected && !running && !error && <p className="text-[13px]">{t("talkConnect.start", { action: t("talk.micOn") })}</p>}
            {copyError && <p role="alert" className="text-[13px] text-[var(--color-warn)] text-center">{t("idea13.copyError")}</p>}
          </div>
        </div>

        <div className="shrink-0 max-h-24 overflow-y-auto max-w-full text-center wrap-anywhere text-[15px] font-medium">
          {error ? <p role="alert" className="text-[var(--color-warn)]">{t("uxliveflow.error")}: {error}</p> :
            <p role="status">
              {state === "off" || state === "muted" ? t(`uxliveflow.${state}`) : t(`talk.state_${state}`)}
              {voiceLoading && <span className="block text-[13px]">{t("talk.voiceLoading")}</span>}
              {fetching && <span className="block text-[13px]">{fetching}</span>}
            </p>}
        </div>
        <TalkControls talk={talk}>
          <Tip text={t("talk.widgetHint")}>
            <button onClick={openTalkWidget} className={side} {...named(t("talk.widget"))}><AppWindow size={16} /></button>
          </Tip>
          {(["current", "archive"] as const).map((tab) => (
            <Tip key={tab} text={t(`talkArchive.${tab}`)}>
              <button onClick={(event) => {
                opener.current = event.currentTarget;
                setPanel(panel === tab ? null : tab);
              }} aria-pressed={panel === tab} className={side} {...named(t(`talkArchive.${tab}`))}>
                {tab === "current" ? <History size={16} /> : <Archive size={16} />}
              </button>
            </Tip>
          ))}
        </TalkControls>
      </section>

      {panel && (
        <aside key={panel} aria-label={t(`talkArchive.${panel}`)} className="fixed inset-0 z-40 lg:static lg:w-96 flex min-h-0 shrink-0 flex-col border-l border-[var(--color-border)] bg-[var(--color-surface)] wrap-anywhere">
          <div className="flex items-center justify-between px-4 border-b border-[var(--color-border)]">
            <h2 className="font-semibold">{t(`talkArchive.${panel}`)}</h2>
            <button autoFocus onClick={close} className="flex items-center gap-1 p-3 text-[13px]"><X size={18} />{t("uxliveflow.back")}</button>
          </div>
          {panel === "archive" ? <TalkArchive /> : <>
          <ol className="flex-1 overflow-y-auto p-3 space-y-2 text-[13px]">
            {turns.length === 0 && <li className="text-[var(--color-muted)]">{t("talk.empty")}</li>}
            {turns.map((x, i) => (
              <li key={i} className={`rounded-lg px-3 py-2 ${x.who === "person" ? "bg-[var(--color-surface-2)]" : "border border-[var(--color-border)]"}`}>
                <span className="block text-[11px] text-[var(--color-muted)]">{x.who === "person" ? t("talk.you") : agent?.agent_name ?? t("talk.agent")}</span>
                {x.who === "agent" && <span className="block text-[11px] text-[var(--color-muted)]">{t("idea13.written")}</span>}
                {x.text}
                {x.who === "agent" && <div className="mt-1 text-[11px] text-[var(--color-muted)]">
                  <span>{t(`idea13.${evidence[i]?.status ?? "unknown"}`)}</span>
                  {evidence[i]?.prefix && <p>{t("idea13.heard", { text: evidence[i].prefix })}</p>}
                </div>}
              </li>
            ))}
          </ol>
          {lastConfirmed && <button className="mx-4 mb-2 rounded-md border border-[var(--color-border)] px-3 py-2 text-left text-[13px]" onClick={() => {
            setCopyError(false);
            void navigator.clipboard.writeText(lastConfirmed).catch(() => setCopyError(true));
          }}>{t("idea13.copyHeard")}</button>}
          <p className="px-4 py-2 text-[11px] text-[var(--color-muted)] border-t border-[var(--color-border)]">{t("talk.heardCount", { n: heard.length })}</p>
          </>}
        </aside>
      )}
    </main>
  );
}
