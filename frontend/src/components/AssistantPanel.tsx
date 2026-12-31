import { useContext, useEffect, useLayoutEffect, useRef, useState } from "react";
import { AMPHION, AmphionSupport, HARU, proposeProfile, readyForDuplex, useTalkPrefs } from "../lib/talkPrefs";
import { haruSupport } from "../lib/duplexPlayback";
import ProfileSlot from "./ProfileSlot";
import { useTranslation } from "react-i18next";
import { Bot, Check, CircleAlert, KeyRound, Loader2, Send, Square, Trash2, Wrench, X } from "lucide-react";
import {
  ASSISTANT_CHANGED, assistantChanged, chatModels, DEFAULT_SERVER_URL, loadFailure, openConversation,
  recipientKey, sendChat, stopChat, useChatStore, validServerUrl, type ChatEntry, type ChatModels, type Provider,
} from "../lib/chat";
import { api, ApiError, slot } from "../lib/api";
import { openSettings } from "../lib/settingsNav";
import { openProjectId, PROJECT_KEY } from "../lib/openProject";
import { useEscapeLayer } from "../lib/escape";
import { currentUiZoom, UI_SCALE_EVENT } from "../lib/uiScale";
import { askCloud } from "../lib/cloudConsent";
import { named } from "../lib/a11y";
import { useStore, type Mode } from "../store";
import { Tip } from "./Hint";
import FieldDictation from "./FieldDictation";
import { byPerson, PERSON_ONLY } from "../lib/person";
import { AnswerReading, AnswerReadings } from "./AnswerReading";
import { ReviewNote } from "./SourceNotes";

const SUGGESTIONS = ["what", "voice", "check", "listen"] as const;
const LIST_ITEM = /^\s*(?:[-*•]|\d+[.)])\s+/;

function usd(amount: number): string {
  if (amount === 0) return "$0";
  return amount >= 0.01 ? `$${amount.toFixed(2)}` : `$${amount.toFixed(4)}`;
}

/** An answer's markdown as the panel shows it: paragraphs with their line breaks, bullet and numbered lists. */
function AnswerText({ text }: { text: string }) {
  return (
    <div className="space-y-2 text-[12px] leading-relaxed">
      {text.split(/\n\s*\n/).filter((block) => block.trim()).map((block, b) => {
        const lines = block.split("\n").filter((line) => line.trim());
        if (lines.every((line) => LIST_ITEM.test(line))) {
          const ordered = /^\s*\d/.test(lines[0] ?? "");
          const List = ordered ? "ol" : "ul";
          return <List key={b} className={`space-y-1 pl-5 ${ordered ? "list-decimal" : "list-disc"}`}>{lines.map((line, l) => <li key={l}>{line.replace(LIST_ITEM, "")}</li>)}</List>;
        }
        return <p key={b} className="whitespace-pre-wrap break-words">{lines.join("\n")}</p>;
      })}
    </div>
  );
}

function NoteProposal({ text }: { text: string }) {
  const { t } = useTranslation();
  const [dismissed, setDismissed] = useState(false);
  if (dismissed) return <p role="status">{t("uxassist.dismissed")}</p>;
  let proposal;
  try {
    proposal = JSON.parse(text);
  } catch {
    return <><AnswerText text={text} /><p role="alert">{t("idea12.invalid")}</p></>;
  }
  const scope = proposal?.sourceNote;
  if (typeof proposal?.title !== "string" || typeof scope?.quote !== "string" ||
    typeof scope.id !== "string" || typeof scope.pid !== "string" ||
    !Number.isInteger(scope.from) || !Number.isInteger(scope.to)) {
    return <><AnswerText text={text} /><p role="alert">{t("idea12.invalid")}</p></>;
  }
  return <section data-mcp-secret="" className="space-y-2 rounded-md border border-[var(--color-border)] p-2 text-[12px]">
    <strong>{t("uxassist.proposal")}</strong>
    <p className="whitespace-pre-wrap">{proposal.title}</p>
    <p>{t("uxassist.scope", { project: scope.pid, item: scope.id, from: scope.from, to: scope.to })}</p>
    <blockquote className="whitespace-pre-wrap border-l-2 border-[var(--color-accent)] pl-2">{scope.quote}</blockquote>
    <div className="flex flex-wrap items-center gap-3">
      <ReviewNote text={text} />
      <button type="button" className="rounded-md border border-[var(--color-border)] px-3 py-2" onClick={() => setDismissed(true)}>{t("common.cancel")}</button>
    </div>
  </section>;
}

function ToolChip({ tool }: { tool: ChatEntry["tools"][number] }) {
  const { t } = useTranslation();
  return (
    <li className="flex min-w-0 items-center gap-1.5 rounded-md border border-[var(--color-border)] bg-[var(--color-surface-2)] px-2 py-1 text-[11px]" title={tool.summary || undefined}>
      {tool.state === "running" ? <Loader2 size={12} className="shrink-0 animate-spin text-[var(--color-accent)]" aria-label={t("chat.toolRunning")} />
        : tool.state === "ok" ? <Check size={12} className="shrink-0 text-[var(--color-accent)]" aria-label={t("chat.toolDone")} />
        : <CircleAlert size={12} className="shrink-0 text-[var(--color-warn)]" aria-label={t("chat.toolFailed")} />}
      <Wrench size={12} className="shrink-0 text-[var(--color-muted)]" aria-hidden />
      <span className="mono min-w-0">{tool.name}</span>
    </li>
  );
}

type Catalog = ChatModels & { address?: string };
type Source = Provider | "unknown";

function validateCatalog(answer: ChatModels) {
  if (!Array.isArray(answer.models) || answer.models.some(m => typeof m?.id !== "string" || !m.id.trim() || typeof m.name !== "string")
    || typeof answer.has_key !== "boolean"
    || (answer.default !== null && typeof answer.default !== "string")
    || (answer.assistant === "agent" && (typeof answer.agent_connected !== "boolean" || typeof answer.agent_polling !== "boolean"))
    || (answer.assistant === "server" && (typeof answer.server_id !== "string" || !answer.server_id.trim()))
    || (answer.assistant !== "server" && "server_id" in answer))
    throw new ApiError("invalid_response", "");
}

async function serverSettings() {
  const { selection } = await api.capabilities();
  const address = slot(selection, "srv_url") || DEFAULT_SERVER_URL;
  if (selection?.assistant !== "server" || !validServerUrl(address)) throw new ApiError("invalid_response", "");
  return { address, model: slot(selection, "assistant_server_model") };
}

function storedProject(mode: Mode) {
  if (mode === "talk") return null;
  try {
    return localStorage.getItem(PROJECT_KEY[mode]);
  } catch (cause) {
    if (cause instanceof DOMException && cause.name === "SecurityError") return openProjectId(mode);
    throw cause;
  }
}

export default function AssistantPanel({ onClose }: { onClose: () => void }) {
  const { t, i18n } = useTranslation();
  const support = useContext(AmphionSupport);
  const ready = readyForDuplex(support);
  const { profile } = useTalkPrefs();
  const [haru, setHaru] = useState<Awaited<ReturnType<typeof haruSupport>>>();
  useEffect(() => {
    let disposed = false;
    haruSupport().then(result => { if (!disposed) setHaru(result); }, () => {
      if (!disposed) setHaru({ problem: "haru.contract" });
    });
    return () => { disposed = true; };
  }, []);
  useEscapeLayer(onClose, true, false);
  const mode = useStore((s) => s.mode);
  const fresh = useStore(s => s.fresh);
  // A deep link masks ordinary setter writes in openProjectId, and editor_open
  // can switch to the already remembered project without changing storage.
  const remembered = useRef<string | null>(null);
  const page = useRef<HTMLElement | null>(null);
  const opened = useRef(0);
  const [generation, setGeneration] = useState(0);
  useLayoutEffect(() => {
    if (mode === "talk") return;
    // Back replaces the editor's main with the home page even when a deep
    // link and an empty storage slot leave both project identifiers unchanged.
    page.current = document.querySelector("main");
    let project = openProjectId(mode);
    remembered.current = storedProject(mode);
    const invalidate = () => {
      opened.current++;
      setGeneration(opened.current);
    };
    const observer = new MutationObserver(() => {
      const nextPage = document.querySelector("main");
      const nextProject = storedProject(mode);
      if (page.current === nextPage && remembered.current === nextProject) return;
      if (remembered.current !== nextProject) project = nextProject;
      page.current = nextPage;
      remembered.current = nextProject;
      invalidate();
    });
    observer.observe(document.body, { subtree: true, childList: true, characterData: true });
    const onOpen = (event: Event) => {
      if (!(event instanceof CustomEvent) || event.detail.key !== PROJECT_KEY[mode]) return;
      // requestOpen writes storage even when it only reopens the linked editor.
      remembered.current = storedProject(mode);
      if (event.detail.pid === project) return;
      project = event.detail.pid;
      invalidate();
    };
    window.addEventListener("speech:open-project", onOpen);
    return () => {
      observer.disconnect();
      window.removeEventListener("speech:open-project", onOpen);
    };
  }, [mode]);
  const entries = useChatStore((s) => s.entries);
  const model = useChatStore((s) => s.model);
  const cost = useChatStore((s) => s.cost);
  const busy = useChatStore((s) => s.busy);
  const localCount = useChatStore(s => s.localCount);
  const [who, setWho] = useState<Catalog | null>(null);
  const [problem, setProblem] = useState<{ source: Source; address?: string } | null>(null);
  const [actionState, setActionState] = useState<"saveFailed" | "changed" | "sendFailed" | null>(null);
  const [pending, setPending] = useState(false);
  const current = useRef<Catalog | null>(null);
  const switching = useRef<Provider | null>(null);
  const retry = useRef<() => void>(() => {});
  const [draft, setDraft] = useState("");
  const composer = useRef<HTMLTextAreaElement>(null);
  // Recheck before native insertText even if recognition beats the page redraw.
  const dictationArea = {
    get current() {
      if (mode !== "talk" && page.current !== document.querySelector("main")) return null;
      if (mode !== "talk" && storedProject(mode) !== remembered.current) return null;
      return opened.current === generation ? composer.current : null;
    },
  };
  const panel = useRef<HTMLElement>(null);
  const history = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const root = document.documentElement;
    const aside = panel.current!;
    const viewport = window.visualViewport;
    const measure = () => {
      // The visual viewport is measured before the root's CSS zoom, fixed offsets after it.
      const zoom = currentUiZoom();
      const width = (viewport ? viewport.width : window.innerWidth) / zoom;
      const height = (viewport ? viewport.height : window.innerHeight) / zoom;
      const panelWidth = Math.min(420, width);
      const top = height < 320 ? 0 : 56;
      aside.style.left = `${(viewport ? viewport.offsetLeft / zoom : 0) + width - panelWidth}px`;
      aside.style.top = `${(viewport ? viewport.offsetTop / zoom : 0) + top}px`;
      aside.style.width = `${panelWidth}px`;
      aside.style.height = `${height - top}px`;
      root.style.setProperty("--assistant-space", width >= 1024 ? `${panelWidth}px` : "0px");
    };
    root.toggleAttribute("data-assistant", true);
    measure();
    window.addEventListener("resize", measure);
    window.addEventListener(UI_SCALE_EVENT, measure);
    viewport?.addEventListener("resize", measure);
    viewport?.addEventListener("scroll", measure);
    return () => {
      window.removeEventListener("resize", measure);
      window.removeEventListener(UI_SCALE_EVENT, measure);
      viewport?.removeEventListener("resize", measure);
      viewport?.removeEventListener("scroll", measure);
      root.removeAttribute("data-assistant");
      root.style.removeProperty("--assistant-space");
    };
  }, []);
  useEffect(() => {
    let request: AbortController | undefined;
    let timer: number | undefined;
    let source: Source = "unknown";
    let previous = useChatStore.getState().recipient;
    const load = async (polling = false) => {
      window.clearTimeout(timer);
      request?.abort();
      request = new AbortController();
      const { signal } = request;
      if (!polling) current.current = null;
      let readingSettings = false;
      try {
        let answer = await chatModels(signal, polling);
        if (signal.aborted) return;
        if (answer?.assistant !== "server" && answer?.assistant !== "agent" && answer?.assistant !== "openrouter")
          throw new ApiError("invalid_response", "");
        source = answer.assistant;
        validateCatalog(answer);
        let address: string | undefined;
        let serverModel = "";
        if (answer.assistant === "server") {
          readingSettings = true;
          // The address and opaque ID come from separate endpoints. Bracket each read with the other.
          const before = await serverSettings();
          if (signal.aborted) return;
          const confirmed = await chatModels(signal, true);
          if (signal.aborted) return;
          if (confirmed?.assistant !== "server" || confirmed.server_id !== answer.server_id)
            throw new ApiError("invalid_response", "");
          validateCatalog(confirmed);
          const after = await serverSettings();
          if (signal.aborted) return;
          if (after.address !== before.address) throw new ApiError("invalid_response", "");
          answer = confirmed;
          address = after.address;
          serverModel = after.model || confirmed.default || "";
        }
        const key = recipientKey(answer);
        if (previous !== key) {
          switching.current = null;
          setPending(false);
          setDraft("");
        }
        previous = key;
        openConversation(answer, serverModel);
        current.current = { ...answer, address };
        setWho(current.current);
        setProblem(null);
        if (source === "agent") timer = window.setTimeout(() => void load(true), 3000);
      } catch (error) {
        if (signal.aborted) return;
        current.current = null;
        let address: string | undefined;
        if (error instanceof ApiError && error.code === "server_unreachable") source = "server";
        if (!readingSettings && (source === "unknown" || source === "server") && !(error instanceof ApiError && error.code === "catalog")) {
          try {
            const { selection } = await api.capabilities();
            if (signal.aborted) return;
            const selected = selection?.assistant;
            if (source === "unknown" && (selected === "agent" || selected === "server" || selected === "openrouter")) source = selected;
            if (source === "server" && selected === "server") {
              const configured = slot(selection, "srv_url") || DEFAULT_SERVER_URL;
              if (validServerUrl(configured)) address = configured;
            }
          } catch {
            if (signal.aborted) return;
            address = undefined;
          }
        }
        source = loadFailure(error, source);
        if (source !== "agent") {
          stopChat();
          setWho(null);
        }
        setProblem({ source, address });
      }
    };
    const changed = (event: Event) => {
      stopChat();
      switching.current = null;
      source = "unknown";
      setPending(false);
      setActionState(event instanceof CustomEvent && event.detail?.conflict ? "changed" : null);
      setWho(null);
      setProblem(null);
      void load();
    };
    retry.current = () => void load();
    void load();
    window.addEventListener(ASSISTANT_CHANGED, changed);
    return () => {
      current.current = null;
      switching.current = null;
      request?.abort();
      window.clearTimeout(timer);
      window.removeEventListener(ASSISTANT_CHANGED, changed);
    };
  }, []);
  useLayoutEffect(() => {
    if (history.current) history.current.scrollTop = entries.length ? history.current.scrollHeight : 0;
  }, [entries, who?.assistant]);
  const byAgent = who?.assistant === "agent";
  const byServer = who?.assistant === "server";
  const byCloud = who?.assistant === "openrouter";
  const available = who && !problem && !pending && !busy && (byAgent || who.models.some(m => m.id === model));
  const chooseProvider = async (value: string) => {
    if (!who || busy || pending || switching.current || value === who.assistant ||
      (value !== "agent" && value !== "server" && value !== "openrouter")) return;
    switching.current = value;
    setPending(true);
    try {
      await api.setSelection("assistant", value);
    } catch {
      if (switching.current === value) {
        switching.current = null;
        setPending(false);
        setActionState("saveFailed");
      }
      return;
    }
    assistantChanged();
  };
  const cancelAnswer = () => {
    stopChat();
    useChatStore.setState(state => ({
      entries: state.entries.map(entry => entry === state.entries.at(-1) && entry.role === "assistant" && !entry.error
        ? { ...entry, error: t("uxassist.stopped") } : entry),
    }));
    composer.current?.focus();
  };
  const chooseModel = async (value: string) => {
    if (!who || who !== current.current || !who.models.some(m => m.id === value)) return;
    if (byServer) {
      setPending(true);
      try {
        await api.setSelection("assistant_server_model", value);
        if (who !== current.current) return;
      } catch {
        if (who === current.current) setActionState("saveFailed");
        return;
      } finally {
        if (who === current.current) setPending(false);
      }
    }
    setActionState(null);
    useChatStore.getState().setModel(value);
  };
  const send = async (text: string) => {
    if (!text.trim() || !who || who !== current.current || !available) return;
    if (byCloud) {
      setPending(true);
      try {
        if (!(await askCloud("assistant", "OpenRouter")) || who !== current.current) return;
        const { selection } = await api.capabilities();
        if (who !== current.current) return;
        if ((selection?.assistant || "openrouter") !== who.assistant) {
          assistantChanged(true);
          return;
        }
      } catch {
        if (who === current.current) setActionState("sendFailed");
        return;
      } finally {
        if (who === current.current) setPending(false);
      }
    }
    if (useChatStore.getState().model !== model || useChatStore.getState().recipient !== recipientKey(who)) return;
    setActionState(null);
    setDraft("");
    void sendChat(text, mode === "talk" ? null : openProjectId(mode), i18n.language, who);
  };
  const box = "bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px] focus:border-[var(--color-accent)] focus:outline-none";
  const recovery = (source: Source, message: string, address?: string) => (
    <div className="shrink-0 space-y-2 p-3 text-[12px]">
      {address && <p>{t("assistantProvider.destination", { address })}</p>}
      <p role="alert" className="text-[var(--color-warn)]">{message}</p>
      <div className="flex flex-wrap gap-2">
        <button type="button" className={box} onClick={() => retry.current()}>{t("assistantProvider.retry")}</button>
        <button type="button" className={box} onClick={() => openSettings(source === "openrouter" ? "cloud:key" : "agent")}>{t("assistantProvider.settings")}</button>
      </div>
    </div>
  );
  const body = () => {
    if (!who) return problem
      ? recovery(problem.source, t(`assistantProvider.${problem.source}Failed`), problem.address)
      : <div aria-busy="true" className="p-6 grid place-items-center"><Loader2 size={16} className="animate-spin text-[var(--color-muted)]" /></div>;
    if (!who.has_key && byCloud) return (
      <div className="flex min-h-0 flex-1 flex-col items-center justify-center-safe gap-3 overflow-y-auto p-4 text-center text-[12px] text-[var(--color-muted)]">
        <Bot size={28} className="shrink-0 text-[var(--color-accent)]" aria-hidden />
        <p className="leading-relaxed">{t("uxassist.noKey")}</p>
        <div className="flex max-w-full flex-wrap justify-center gap-2">
          <button onClick={() => openSettings("cloud:key")} className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md bg-[var(--color-accent)] text-[var(--color-on-accent)] font-semibold"><KeyRound size={13} />{t("chat.openKeys")}</button>
          <button onClick={() => openSettings("agent")} className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md border border-[var(--color-border)] hover:border-[var(--color-accent)]"><Bot size={13} />{t("chat.useAgent")}</button>
        </div>
      </div>
    );
    const models = who.models;
    return (
      <>
        {byServer && <div className="shrink-0 px-3 pt-2 text-[11px]">
          {t("assistantProvider.destination", { address: who.address })}{" "}
          <button className="underline" onClick={() => openSettings("agent")}>{t("assistantProvider.settings")}</button>
        </div>}
        <div className="flex shrink-0 flex-wrap items-center gap-2 border-b border-[var(--color-border)] px-3 py-2">
          {byAgent ? (
            <span className="flex min-w-0 flex-1 items-center gap-1.5 text-[12px] text-[var(--color-muted)]"><Bot size={13} className="shrink-0 text-[var(--color-accent)]" aria-hidden />{t("chat.byAgent")}</span>
          ) : (
            <>
              <label className="min-w-0 grow basis-32 text-[12px]">
                {t("chat.model")}
                <select value={model} disabled={busy || pending || !!problem} onChange={e => void chooseModel(e.target.value)} aria-label={t("chat.model")} className={`${box} block w-full min-w-0`}>
                  {!model && <option value="" disabled>{t("chat.model")}</option>}
                  {models.map((m) => <option key={m.id} value={m.id}>{m.name}</option>)}
                </select>
              </label>
              {byCloud && <Tip text={t("chat.costHint")} className="shrink-0 inline-flex"><span className="mono text-[11px] tabnum text-[var(--color-muted)]">{usd(cost)}</span></Tip>}
            </>
          )}
          <button disabled={busy || entries.length === 0} onClick={() => useChatStore.getState().clear()} {...named(t("chat.clear"))} className="p-1.5 rounded-md text-[var(--color-muted)] hover:text-[var(--color-warn)] disabled:opacity-40"><Trash2 size={14} /></button>
        </div>
        {problem ? recovery(problem.source, t(`assistantProvider.${problem.source}Failed`), problem.address)
          : !byAgent && !model ? recovery(who.assistant, t(models.length ? "assistantProvider.choose" : byServer ? "providers.serverNoModels" : "assistantProvider.openrouterFailed"))
          : byAgent && <p role="status" className="shrink-0 px-3 pt-2 text-[11px]">
            {t(who.agent_connected ? "assistantProvider.connected" : "assistantProvider.disconnected")}{" "}
            {t(who.agent_polling ? "assistantProvider.polling" : "assistantProvider.idle")}
          </p>}
        <div ref={history} className="min-h-12 flex-1 space-y-3 overflow-y-auto px-3 py-2" aria-live="polite">
          {!!localCount && <p className="text-[11px] text-[var(--color-muted)]">{t("assistantProvider.localHistory")}</p>}
          {entries.length === 0 && (
            <div className="space-y-2 pt-1">
              <p className="text-[12px] leading-relaxed text-[var(--color-muted)]">{t(byServer ? "assistantProvider.shared" : byAgent ? "chat.introAgent" : "chat.intro")}</p>
              <div className="flex flex-col gap-1.5">
                {SUGGESTIONS.map((key) => (
                  <button key={key} type="button" disabled={!available} onClick={() => send(t(`chat.suggestions.${key}`))} className="rounded-md border border-[var(--color-border)] bg-[var(--color-surface-2)] px-2.5 py-1.5 text-left text-[12px] hover:border-[var(--color-accent)]">{t(`chat.suggestions.${key}`)}</button>
                ))}
              </div>
            </div>
          )}
          <AnswerReadings key={recipientKey(who)}>
          {entries.map((entry) => entry.role === "user" ? (
            <div key={entry.id} className="ml-6 rounded-lg bg-[color-mix(in_oklab,var(--color-accent)_15%,transparent)] px-3 py-2 text-[12px] leading-relaxed whitespace-pre-wrap break-words">{entry.text}</div>
          ) : (
            <div key={entry.id} className="space-y-1.5">
              {entry.tools.length > 0 && <ul className="space-y-1" aria-label={t("chat.tools")}>{entry.tools.map((tool) => <ToolChip key={tool.id} tool={tool} />)}</ul>}
              {entry.text.trim() && entry.error === null && !(busy && entry === entries.at(-1)) &&
                !entry.tools.some(tool => tool.state === "running")
                ? entry.text.trim().startsWith("{") && entry.text.includes('"sourceNote"')
                  ? <NoteProposal text={entry.text} />
                  : <><AnswerText text={entry.text} /><AnswerReading entry={entry} /></>
                : entry.text && <AnswerText text={entry.text} />}
              {!entry.text && !entry.error && busy && entry === entries[entries.length - 1] && entry.tools.every((tool) => tool.state !== "running") && <Loader2 size={14} className="animate-spin text-[var(--color-accent)]" aria-label={t("chat.thinking")} />}
              {entry.error && <p role="alert" className="flex gap-1 text-[11px] text-[var(--color-warn)]"><CircleAlert size={12} className="mt-px shrink-0" />{entry.error}</p>}
            </div>
          ))}
          </AnswerReadings>
        </div>
        <form onSubmit={(e) => { e.preventDefault(); send(draft); }} className="shrink-0 border-t border-[var(--color-border)] p-2">
          <div className="flex flex-wrap items-end gap-2">
            <div className="dictation-field min-w-0 flex-1">
            <textarea ref={composer} value={draft} onChange={(e) => setDraft(e.target.value)} rows={2}
              onKeyDown={(e) => { if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); send(draft); } }}
              placeholder={t("chat.placeholder")} aria-label={t("chat.placeholder")} className={`${box} min-w-0 max-h-40 min-h-[52px] flex-1 resize-none`} />
            <span {...PERSON_ONLY} className="contents" onClickCapture={event => { if (!byPerson(event)) event.stopPropagation(); }}>
              <FieldDictation inset area={dictationArea} value={draft} onChange={setDraft} disabled={pending}
                targetKey={JSON.stringify([recipientKey(who), model, mode, fresh, generation])} />
            </span>
            </div>
            {busy
              ? <button key="stop" type="button" onClick={cancelAnswer} {...named(t("chat.stop"))} className="flex min-h-9 max-w-full items-center gap-1 rounded-md border border-[var(--color-warn)] px-2 text-[12px]"><Square size={14} />{t("chat.stop")}</button>
              : <button type="submit" disabled={!draft.trim() || !available} {...named(t("chat.send"))} className="h-9 w-9 shrink-0 grid place-items-center rounded-md bg-[var(--color-accent)] text-[var(--color-on-accent)] disabled:opacity-40"><Send size={14} /></button>}
          </div>
          <p className="mt-1 text-[11px] text-[var(--color-muted)]">{t(byServer ? "assistantProvider.serverNote" : byAgent ? "assistantProvider.agentNote" : "chat.footnote")}</p>
        </form>
      </>
    );
  };
  return (
    <aside ref={panel} role="complementary" aria-label={t("chat.title")} className="fixed z-[45] flex flex-col overflow-y-auto overscroll-contain wrap-anywhere border-l border-[var(--color-border)] bg-[var(--color-surface)] shadow-2xl anim-fade [&_:focus-visible]:outline-2 [&_:focus-visible]:outline-[var(--color-accent)]">
      <div className="flex shrink-0 items-center justify-between gap-2 px-3 min-h-11 border-b border-[var(--color-border)]">
        <h2 className="inline-flex min-w-0 items-center gap-1.5 text-[13px] font-semibold"><Bot size={15} className="shrink-0 text-[var(--color-accent)]" />{t("chat.title")}</h2>
        <button onClick={onClose} {...named(t("a11y.close"))} className="grid size-9 shrink-0 place-items-center rounded text-[var(--color-muted)] hover:text-[var(--color-text)]"><X size={15} /></button>
      </div>
      {actionState && <p role="alert" className="shrink-0 p-2 text-[11px] text-[var(--color-warn)]">{t(`assistantProvider.${actionState}`)}</p>}
      {who && <div className="flex shrink-0 flex-wrap items-end gap-2 px-3 pt-2 text-[12px]">
        <label className="min-w-0 grow basis-40">{t("chat.who")}
          <select name="assistant" value={who.assistant} disabled={busy || pending}
            className={`${box} block w-full`} onChange={event => void chooseProvider(event.target.value)}>
            <option value="openrouter">{t("chat.whoModel")}</option>
            <option value="server">{t("assistantProvider.server")}</option>
            <option value="agent">{t("uxassist.agent")}</option>
          </select>
        </label>
        {!byServer && <button type="button" className="py-1 underline" onClick={() => openSettings("agent")}>{t("assistantProvider.settings")}</button>}
      </div>}
      {body()}
      <details className="shrink-0 space-y-1 border-t border-[var(--color-border)] p-3 text-[12px]">
        <summary className="cursor-pointer">{t("uxassist.live")}</summary>
        <label className="block">{t("amphion.profile")}
          <select name="liveProfile" className={`${box} w-full`} value={profile ?? ""}
            onChange={e => {
              const value = e.target.value;
              if (value === HARU && haru?.binding) proposeProfile({ profile: HARU, identity: haru.identity });
              if (value === AMPHION && ready) proposeProfile({ profile: AMPHION });
              if (!value) proposeProfile({});
            }}>
            <option value="">{t("amphion.classic")}</option>
            {ready && <option value={AMPHION}>{t("amphion.model")}</option>}
            {!ready && profile === AMPHION && <option disabled value={profile}>{t("amphion.blocked")}</option>}
            {(haru?.binding || profile === HARU) && <option disabled={!haru?.binding} value={HARU}>{t("haru.model")}</option>}
          </select>
        </label>
        {haru?.problem && <p role="status">{t(haru.problem)}</p>}
        {profile === HARU && haru?.binding && <>
          <p>{haru.backend}</p>
          <ProfileSlot binding={haru.binding} allowed values={{ route_id: haru.binding.route_id, session: {}, request: {} }} onChange={null} />
        </>}
        {profile !== HARU && <div role="status">
          {support && (["compatible", "installed", "memory", "language"] as const).map(key =>
            <p key={key}>{t(`amphion.${key}`)} {t(support[key] === true ? "amphion.yes" : support[key] === false ? "amphion.no" : "amphion.unknown")}</p>)}
          {t(ready ? "amphion.start" : "amphion.blocked")}
        </div>}
      </details>
    </aside>
  );
}
