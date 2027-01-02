import StudioMark from "./StudioMark";
import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { CircleAlert, AudioLines, Bot, ChevronDown, Ear, HelpCircle, Loader2, MoreHorizontal, Plus, Radio, ScrollText, Search, Settings, Users, type LucideIcon } from "lucide-react";
import { interfaceLanguageName, LANGS, setLang, type Lang } from "../../lib/i18n";
import { appVersion } from "../../lib/appVersion";
import { OPEN_HELP_EVENT, OPEN_SETTINGS_EVENT, SETTINGS_SECTIONS } from "../../lib/settingsNav";
import { JOURNAL_CHANGED, bridgeError, takeArgs, textArg, useBridgeCommand, useChanged } from "../../lib/mcpBridge";
import { errorText } from "../../lib/voices";
import { useCommands, type Command } from "../../lib/commands";
import { setSimpleMode, useSimpleMode } from "../../lib/simpleMode";
import { useShortcuts } from "../../lib/shortcuts";
import { useEscapeLayer } from "../../lib/escape";
import { useStore, type Activity, type Mode } from "../../store";
import type { JobKind } from "../../lib/api";
import en from "../../locales/en.json";
import SettingsModal from "../settings/SettingsModal";
import WhatsNew from "../WhatsNew";
import ProxySection from "../ProxySection";
import AgentPanel from "../AgentPanel";
import ModelsSection from "../setup/ModelsSection";
import PresetsSection from "../setup/PresetsSection";
import HelpModal from "./HelpModal";
import MicIndicator from "./MicIndicator";
import { useCanStartFresh, useTopBarLayout } from "./TopBarLayout";
import { OPEN_PALETTE_EVENT } from "./CommandPalette";
import VoiceLibrary from "../voices/VoiceLibrary";
import AssistantPanel from "../AssistantPanel";

function LanguageSwitcher() {
  const { t, i18n } = useTranslation();
  return (
    <select value={i18n.language as Lang} onChange={(e) => setLang(e.target.value as Lang)} aria-label={t("prefs.uiLanguage")}
      className="shrink-0 group-data-[fit=compact]:min-h-10 bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-2 py-1 text-sm">
      {LANGS.map((l) => <option key={l} value={l} lang={l} aria-label={interfaceLanguageName(l)} title={interfaceLanguageName(l)}>{l.toUpperCase()}</option>)}
    </select>
  );
}

const MODE_ITEMS: readonly { id: Mode; icon: LucideIcon; label: "modes.speech" | "modes.listening" | "modes.talk"; hint: "modes.speechHint" | "modes.listeningHint" | "modes.talkHint" }[] = [
  { id: "speech", icon: AudioLines, label: "modes.speech", hint: "modes.speechHint" },
  { id: "listening", icon: Ear, label: "modes.listening", hint: "modes.listeningHint" },
  { id: "talk", icon: Radio, label: "modes.talk", hint: "modes.talkHint" },
];

function ModeSwitcher() {
  const { t } = useTranslation();
  const keys = useShortcuts();
  const mode = useStore((s) => s.mode);
  const setMode = useStore((s) => s.setMode);
  return (
    <div role="tablist" aria-label={t("modes.label")} className="studio-tabs flex shrink-0 items-center gap-0.5 rounded-lg bg-[var(--color-surface-2)] border border-[var(--color-border)] p-0.5">
      {MODE_ITEMS.map(({ id, icon: Icon, label, hint }) => {
        const active = mode === id;
        return (
          <button key={id} type="button" role="tab" aria-selected={active} onClick={() => setMode(id)} title={t(hint, { keys: id === "speech" ? keys.modeSpeech : id === "listening" ? keys.modeListening : keys.modeLive })} aria-label={t(label)}
            className="flex h-7 items-center justify-center gap-1.5 rounded-md px-3 group-data-[fit=compact]:w-7 group-data-[fit=compact]:px-0 text-[12px] font-medium transition-colors">
            <Icon size={14} />
            <span className="hidden group-data-[fit=full]:inline">{t(label)}</span>
          </button>
        );
      })}
    </div>
  );
}

type JournalGroup = { event: Activity; message: string; times: number[]; key: number; expanded: boolean };
type JournalProps = { activities: Activity[]; words: (event: Activity) => string };
type JournalSnapshot = JournalProps & { groups: JournalGroup[]; nextKey: number; focused: number | null };

function reconcileJournal(prior: JournalSnapshot, activities: Activity[], rows: JournalGroup[]) {
  // Local and persisted timestamps can differ. Align the ordered events with
  // gaps on either side, preferring exact matches over any number of retimings.
  const identity = (event: Activity) => JSON.stringify(event, Object.keys(event).filter(key => key !== "t").sort());
  const before = prior.activities.map(identity);
  const after = activities.map(identity);
  const oldRows = prior.groups.flatMap(group => group.times.map(() => group));
  const exact = Math.min(before.length, after.length) + 1;
  const scores = Array.from({ length: before.length + 1 }, () => new Uint32Array(after.length + 1));
  for (let i = 0; i < before.length; i++) {
    for (let j = 0; j < after.length; j++) {
      const weight = prior.activities[i].t === activities[j].t ? exact : 1;
      const match = before[i] === after[j] ? scores[i][j] + weight : 0;
      scores[i + 1][j + 1] = Math.max(match, scores[i][j + 1], scores[i + 1][j]);
    }
  }

  const overlaps = new Map<JournalGroup, Map<JournalGroup, number>>();
  let i = before.length;
  let j = after.length;
  while (i > 0 && j > 0) {
    const score = scores[i][j];
    if (score === scores[i][j - 1]) { j--; continue; }
    if (score === scores[i - 1][j]) { i--; continue; }
    const old = oldRows[--i];
    const group = rows[--j];
    if ((old.times.length > 1) !== (group.times.length > 1)) continue;
    const targets = overlaps.get(old) ?? new Map<JournalGroup, number>();
    targets.set(group, (targets.get(group) ?? 0) + (score - scores[i][j]));
    overlaps.set(old, targets);
  }

  // A split can reuse a key only once. A merge keeps the focused button
  // and inherits expansion even when a different contributor was expanded.
  const contributors = new Map<JournalGroup, JournalGroup[]>();
  for (const [old, targets] of overlaps) {
    const [target] = [...targets].sort((a, b) => b[1] - a[1])[0];
    const sources = contributors.get(target);
    if (sources) sources.push(old);
    else contributors.set(target, [old]);
  }
  for (const [group, sources] of contributors) {
    const focused = sources.find(source => source.key === prior.focused);
    const expanded = sources.find(source => source.expanded);
    group.key = (focused ?? expanded ?? sources[0]).key;
    group.expanded = !!expanded;
  }
}

function journalGroups({ activities, words }: JournalProps, prior?: JournalSnapshot): JournalSnapshot {
  const groups: JournalGroup[] = [];
  let nextKey = prior?.nextKey ?? 0;
  const rows: JournalGroup[] = [];
  activities.forEach(event => {
    const message = words(event);
    const previous = groups.at(-1);
    const fields = Object.keys(event) as (keyof Activity)[];
    if (previous && previous.message === message &&
        fields.length === Object.keys(previous.event).length &&
        fields.every(field => field === "t" || (Object.hasOwn(previous.event, field) && previous.event[field] === event[field]))) {
      previous.times.push(event.t);
      rows.push(previous);
    } else {
      const group = { event, message, times: [event.t], key: -1, expanded: false };
      groups.push(group);
      rows.push(group);
    }
  });
  if (prior) reconcileJournal(prior, activities, rows);
  for (const group of groups) {
    if (group.key === -1) group.key = nextKey++;
  }
  const focused = prior && groups.some(group => group.key === prior.focused) ? prior.focused : null;
  return { activities, words, groups, nextKey, focused };
}

function JournalRows(props: JournalProps) {
  const [snapshot, setSnapshot] = useState(() => journalGroups(props));
  if (snapshot.activities !== props.activities || snapshot.words !== props.words) {
    setSnapshot(journalGroups(props, snapshot));
  }
  const focus = (focused: number | null) => setSnapshot(current => ({ ...current, focused }));
  const toggle = (key: number) => setSnapshot(current => ({
    ...current,
    groups: current.groups.map(group => group.key === key ? { ...group, expanded: !group.expanded } : group),
  }));
  return snapshot.groups.map((group, index) => (
    <JournalRow key={group.key} group={group} position={snapshot.groups.length - index} focus={focus} toggle={toggle} />
  )).reverse();
}

function restoreJournalFocus(button: HTMLButtonElement | null) {
  if (!button) return;
  return () => {
    if (document.activeElement === button) button.closest<HTMLElement>('[role="log"]')?.focus();
  };
}

function JournalRow({ group, position, focus, toggle }: {
  group: JournalGroup; position: number; focus: (key: number | null) => void; toggle: (key: number) => void;
}) {
  const { t, i18n } = useTranslation();
  const { event, message, times, expanded } = group;
  const fmt = (ms: number) => new Date(ms).toLocaleTimeString(i18n.language);
  const total = times.length.toLocaleString(i18n.language);
  const latest = fmt(times[times.length - 1]);
  const kind = event.kind === "agent" ? t("bridge.agent") : event.kind === "error" ? t("r34journal.error")
    : event.kind === "done" ? t("r34journal.done") : t("r34journal.work");
  return (
    <div className="flex items-start gap-2 px-2 py-1 text-[12px]">
      <time className="mono text-[10px] text-[var(--color-muted)]/70 tabnum shrink-0 mt-[3px]">{latest}</time>
      {event.kind === "agent"
        ? <Bot size={12} aria-label={t("bridge.agent")} className="shrink-0 mt-[3px] text-[var(--color-accent)]" />
        : event.kind === "error" ? <CircleAlert size={13} className="mt-0.5 shrink-0 text-[var(--color-warn)]" />
        : <span className={`w-1.5 h-1.5 rounded-full shrink-0 mt-1.5 ${event.kind === "done" ? "bg-[var(--color-accent)]" : "bg-[var(--color-muted)]"}`} />}
      <div className="min-w-0">
        <span className={`leading-snug break-words ${event.kind === "error" ? "text-[var(--color-warn)]" : "text-[var(--color-text)]"}`}>{message}</span>
        {times.length > 1 && (
          <button ref={restoreJournalFocus} type="button" aria-expanded={expanded}
            aria-label={t(expanded ? "r34journal.hide" : "r34journal.show", {
              total, message, latest, kind, position: position.toLocaleString(i18n.language),
            })}
            onFocus={() => focus(group.key)} onBlur={() => focus(null)} onClick={() => toggle(group.key)}
            className="ml-1 inline-flex items-center rounded-md bg-[var(--color-surface-2)] px-1.5 py-0.5 text-[var(--color-text)] hover:text-[var(--color-accent)]">
            {t("r34journal.total", { total })}<ChevronDown size={12} className={expanded ? "rotate-180" : ""} />
          </button>
        )}
        {expanded && (
          <ul className="flex flex-wrap gap-x-3 mono text-[11px] text-[var(--color-muted)] tabnum">
            {times.slice(0, -1).reverse().map((time, index) => <li key={index}><time>{fmt(time)}</time></li>)}
          </ul>
        )}
      </div>
    </div>
  );
}

// Статус-строка в шапке: текущее действие приложения + разворот по клику в полный журнал (что делалось).
function StatusBar() {
  const { t } = useTranslation();
  const activities = useStore((s) => s.activities);
  const loadJournal = useStore((s) => s.loadJournal);
  const reload = useCallback(() => {
    loadJournal().catch((problem: unknown) => {
      useStore.setState((s) => ({ activities: [...s.activities, { t: Date.now(), text: t("status.journalFailed", { error: errorText(problem) }), kind: "error" }] }));
    });
  }, [loadJournal, t]);
  useEffect(reload, [reload]);
  useChanged(JOURNAL_CHANGED, reload);
  const words = useCallback((a: Activity) => {
    if (!a.verb) return a.text;
    const verb = a.verb in en.journal.verb ? t(`journal.verb.${a.verb as keyof typeof en.journal.verb}`) : a.verb;
    const kind = a.noun && a.noun in en.journal.kind ? t(`journal.kind.${a.noun as keyof typeof en.journal.kind}`) : (a.noun ?? "");
    return t("journal.line", { verb, kind, target: a.target ? ` ${t("journal.quoted", { name: a.target })}` : "" });
  }, [t]);
  const progress = useStore((s) => s.progress);
  const firstRun = useStore((s) => s.stage === "setup");
  const [open, setOpen] = useState(false);
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const tick = window.setInterval(() => setNow(Date.now()), 2000);
    return () => window.clearInterval(tick);
  }, []);
  const trigger = useRef<HTMLButtonElement>(null);
  const log = useRef<HTMLDivElement>(null);
  const logId = useId();
  const close = () => { setOpen(false); trigger.current?.focus(); };
  useEscapeLayer(close, open, false);
  useLayoutEffect(() => { if (open) log.current?.focus(); }, [open]);
  const [seen, setSeen] = useState(0);
  const last = activities[activities.length - 1];
  const busy = progress.pct != null || (!!progress.stage && !["", "done", "error"].includes(progress.stage));
  const stageText = progress.stage in en.jobs.kind ? t(`jobs.kind.${progress.stage as JobKind}`) : t("status.working");
  const eta = (() => {
    if (progress.eta == null || progress.etaAt == null) return "";
    const left = progress.eta - Math.max(0, Math.floor((now - progress.etaAt) / 1000));
    if (left <= 0) return "";
    return ` · ${t("status.eta", { time: left >= 3600 ? `${Math.floor(left / 3600)}:${String(Math.floor((left % 3600) / 60)).padStart(2, "0")}:${String(left % 60).padStart(2, "0")}` : `${Math.floor(left / 60)}:${String(left % 60).padStart(2, "0")}` })}`;
  })();
  const busyText = `${progress.msg || stageText}${progress.pct != null ? ` · ${progress.pct}%` : ""}`;
  // a finished step stays in the bar for a moment; an error stays until the log is opened
  const errored = !busy && last?.kind === "error" && last.t > seen;
  const recent = !!last && (errored || now - last.t < 10_000);
  const text = busy ? busyText + eta : (recent && last ? words(last) : t(firstRun ? "status.setupNeeded" : "status.idle"));
  return (
    <div className="w-24 grow shrink-0 group-data-[fit=compact]:w-7"
      onBlur={(e) => { if (open && e.relatedTarget && !e.currentTarget.contains(e.relatedTarget)) setOpen(false); }}>
      <span className="sr-only" role="status" aria-live="polite">{busy ? busyText : text}</span>
      <div className="@container flex justify-center">
        <button ref={trigger} aria-controls={open ? logId : undefined} onClick={() => { setOpen((o) => !o); setSeen(Date.now()); }}
          title={t("status.log")} aria-label={`${t("status.log")}: ${text}`} aria-expanded={open}
          className="inline-flex h-8 min-w-7 items-center justify-center gap-1.5 max-w-full px-1.5 rounded-md text-[12px] text-[var(--color-muted)] hover:text-[var(--color-text)] hover:bg-[var(--color-surface-2)] transition-colors">
          {busy
            ? <Loader2 size={13} className="animate-spin text-[var(--color-accent)] shrink-0" />
            : <span className={`w-1.5 h-1.5 rounded-full shrink-0 ${errored ? "bg-[var(--color-warn)]" : "bg-[var(--color-accent)]"}`} />}
          <span className="truncate hidden @[80px]:inline">{text}</span>
          {activities.length > 0 && <ChevronDown size={13} className={`hidden @[48px]:block shrink-0 transition-transform ${open ? "rotate-180" : ""}`} />}
        </button>
      </div>
      {open && (
        <div className="fixed inset-0 z-[55] flex items-start justify-center px-2 pt-14 pb-2" onClick={close}>
          <div ref={log} id={logId} tabIndex={-1} role="log" aria-label={t("status.log")} onClick={(e) => e.stopPropagation()}
            className="w-full min-w-0 max-w-[560px] max-h-full overflow-y-auto overscroll-contain wrap-anywhere rounded-lg border border-[var(--color-border)] bg-[var(--color-surface)] shadow-xl p-1.5">
            <div className="flex flex-wrap items-center justify-between px-2 py-1 mb-1 border-b border-[var(--color-border)]">
              <span className="text-[11px] uppercase tracking-wide text-[var(--color-muted)] inline-flex items-center gap-1.5"><ScrollText size={13} />{t("status.log")}</span>
              {activities.length > 0 && <button onClick={() => {
                log.current?.focus();
                useStore.getState().clearJournal().catch((problem: unknown) => useStore.setState((s) => ({ activities: [...s.activities, { t: Date.now(), text: errorText(problem), kind: "error" }] })));
              }} className="text-[11px] text-[var(--color-muted)] hover:text-[var(--color-text)] transition-colors">{t("status.clear")}</button>}
            </div>
            {activities.length === 0 && <div className="text-[11px] text-[var(--color-muted)]/60 py-3 text-center">—</div>}
            <JournalRows activities={activities} words={words} />
          </div>
        </div>
      )}
    </div>
  );
}

const settingsRequest = (target: string) => (cur: { request: number } | null) => ({ target, request: (cur?.request ?? 0) + 1 });

function MoreMenu({ ready, assistant, onVoices, onAssistant, onNew, onHelp, onSettings }: {
  ready: boolean;
  assistant: boolean;
  onVoices: () => void;
  onAssistant: () => void;
  onNew: (() => void) | null;
  onHelp: () => void;
  onSettings: () => void;
}) {
  const { t, i18n } = useTranslation();
  const keys = useShortcuts();
  const { menu, compact, open, setOpen, trigger, panel } = useTopBarLayout(i18n.language, ready, assistant);
  const panelId = useId();
  const closed = compact && !open;
  const close = () => { setOpen(false); trigger.current?.focus(); };
  useEscapeLayer(close, open, false);
  const item = (Icon: LucideIcon, label: string, act: () => void,
    { title = label, pressed, secondary }: { title?: string; pressed?: boolean; secondary?: boolean }) => (
    <button type="button" onClick={act} title={title} aria-label={title} aria-pressed={pressed}
      className={`inline-flex shrink-0 items-center gap-1.5 px-2 h-8 rounded-lg text-[12px] font-medium transition-colors hover:text-[var(--color-accent)]
        group-data-[fit=compact]:h-auto group-data-[fit=compact]:min-h-11 group-data-[fit=compact]:text-sm group-data-[fit=compact]:text-left group-data-[fit=compact]:hover:bg-[var(--color-surface-2)]
        ${secondary ? "text-[var(--color-muted)]" : "border border-[var(--color-border)] hover:border-[var(--color-accent)] aria-pressed:border-[var(--color-accent)] aria-pressed:text-[var(--color-accent)]"}`}>
      <Icon size={16} className="shrink-0" />
      <span className={secondary ? "hidden group-data-[fit=compact]:inline" : "group-data-[fit=icons]:hidden"}>{label}</span>
    </button>
  );
  return (
    <div ref={menu} className="contents" onBlur={(e) => {
      if (open && e.relatedTarget && !e.currentTarget.contains(e.relatedTarget)) setOpen(false);
    }}>
      {compact && (
        <button type="button" ref={trigger} onClick={() => setOpen(!open)} aria-expanded={open} aria-controls={panelId} aria-label={t("nav.more")} title={t("nav.more")}
          className="absolute group-data-[fit=compact]:static grid place-items-center w-9 h-10 rounded-lg hover:bg-[var(--color-surface-2)]"><MoreHorizontal size={20} /></button>
      )}
      <div inert={closed} aria-hidden={closed || undefined}
        onClick={(e) => { if (open && (e.target === e.currentTarget || (e.target as Element).closest("button"))) close(); }}
        className={closed ? "contents group-data-[fit=compact]:hidden" : `contents group-data-[fit=compact]:fixed group-data-[fit=compact]:inset-0 group-data-[fit=compact]:z-[55]
          group-data-[fit=compact]:flex group-data-[fit=compact]:justify-end group-data-[fit=compact]:items-start
          group-data-[fit=compact]:px-2 group-data-[fit=compact]:pt-14 group-data-[fit=compact]:pb-2`}>
        <div ref={panel} id={panelId} role="group" aria-label={t("nav.more")}
          className="flex items-center gap-1.5 group-data-[fit=compact]:flex-col group-data-[fit=compact]:items-stretch
            group-data-[fit=compact]:w-full group-data-[fit=compact]:max-w-64 group-data-[fit=compact]:min-w-0 group-data-[fit=compact]:max-h-full
            group-data-[fit=compact]:overflow-y-auto group-data-[fit=compact]:overscroll-contain group-data-[fit=compact]:wrap-anywhere
            group-data-[fit=compact]:rounded-xl group-data-[fit=compact]:border group-data-[fit=compact]:border-[var(--color-border)]
            group-data-[fit=compact]:bg-[var(--color-surface)] group-data-[fit=compact]:shadow-xl group-data-[fit=compact]:p-1.5">
          <div id="dock-slot" className="flex shrink-0 items-center gap-2 empty:hidden group-data-[fit=compact]:flex-wrap group-data-[fit=compact]:[&>button]:max-w-full group-data-[fit=compact]:[&>button]:whitespace-normal" />
          {ready && item(Users, t("voices.open"), onVoices, { title: t("voices.title") })}
          {ready && item(Bot, t("chat.title"), onAssistant, { pressed: assistant })}
          {!onNew && ready && <span aria-hidden="true" data-new-space="" className="hidden shrink-0 items-center gap-1.5 px-2 border text-[12px] font-medium"><Plus size={16}/><span className="group-data-[fit=icons]:hidden">{t("nav.new")}</span></span>}
          {onNew && item(Plus, t("nav.new"), onNew, { title: t("nav.newTitle", { keys: keys.new }) })}
          {item(Search, t("hotkeys.palette"), () => window.dispatchEvent(new Event(OPEN_PALETTE_EVENT)), { secondary: true, title: `${t("hotkeys.palette")} (${keys.palette})` })}
          {item(HelpCircle, t("help.title"), onHelp, { secondary: true, title: `${t("help.title")} (${keys.help})` })}
          {item(Settings, t("prefs.title"), onSettings, { secondary: true, title: `${t("prefs.title")} (${keys.settings})` })}
          <LanguageSwitcher />
        </div>
      </div>
    </div>
  );
}

export default function TopBar() {
  const { t } = useTranslation();
  const version = appVersion();
  const ready = useStore((s) => s.stage === "ready");
  const startFresh = useStore((s) => s.startFresh);
  const mode = useStore((s) => s.mode);
  const canStart = useCanStartFresh(mode, ready);
  // Открытые настройки: цель «раздел[:часть]» и номер запроса — повторный запрос той же цели снова ведёт к ней.
  const [settings, setSettings] = useState<{ target: string; request: number } | null>(null);
  const [help, setHelp] = useState(false);
  const [voices, setVoices] = useState(false);
  const setOverlay = useStore((s) => s.setOverlay);
  const settingsOpen = settings !== null;
  useEffect(() => { setOverlay(settingsOpen ? "settings" : voices ? "library" : null); }, [settingsOpen, voices, setOverlay]);
  const [assistant, setAssistant] = useState(false);
  const openSettingsAt = (target: string) => setSettings(settingsRequest(target));
  useEffect(() => {
    const open = (e: Event) => setSettings(settingsRequest((e as CustomEvent<string>).detail));
    const openHelp = () => setHelp(true);
    window.addEventListener(OPEN_SETTINGS_EVENT, open);
    window.addEventListener(OPEN_HELP_EVENT, openHelp);
    return () => {
      window.removeEventListener(OPEN_SETTINGS_EVENT, open);
      window.removeEventListener(OPEN_HELP_EVENT, openHelp);
    };
  }, []);
  useBridgeCommand("open_settings", (args) => {
    takeArgs("ui_open_settings", args, ["section"]);
    const section = textArg("ui_open_settings", args, "section") ?? "models";
    if (!(SETTINGS_SECTIONS as readonly string[]).includes(section)) throw bridgeError("bad_value", { command: "ui_open_settings", field: "section", expected: SETTINGS_SECTIONS.join(", ") });
    openSettingsAt(section);
    return { open: "settings", section };
  });
  useBridgeCommand("open_help", (args) => { takeArgs("ui_open_help", args, []); setHelp(true); return { open: "help" }; });
  const group = t("palette.groups.window");
  const keys = useShortcuts();
  const setMode = useStore((s) => s.setMode);
  const simple = useSimpleMode();
  useCommands("topbar", [
    ...(ready ? [
      { id: "mode-speech", label: `${t("hotkeys.modeSpeech")} (${keys.modeSpeech})`, group, run: () => setMode("speech") },
      { id: "mode-listening", label: `${t("hotkeys.modeListening")} (${keys.modeListening})`, group, run: () => setMode("listening") },
      { id: "mode-live", label: `${t("hotkeys.modeLive")} (${keys.modeLive})`, group, run: () => setMode("talk") },
      { id: "new", label: t("nav.newTitle", { keys: keys.new }), group, run: startFresh, disabled: !canStart },
      { id: "voices", label: t("voices.title"), group, run: () => setVoices(true) },
      { id: "assistant", label: t("chat.title"), group, run: () => setAssistant((open) => !open) },
    ] : []),
    { id: "help", label: `${t("help.title")} (${keys.help})`, group, run: () => setHelp(true) },
    { id: "simple", label: simple ? t("simple.turnOff") : t("simple.turnOn"), group, run: () => setSimpleMode(!simple) },
    ...SETTINGS_SECTIONS.map((section): Command => ({ id: `settings-${section}`, label: `${t("prefs.title")}: ${t(`prefs.sections.${section}`)}${section === "models" ? ` (${keys.settings})` : ""}`, group, run: () => openSettingsAt(section) })),
  ]);
  return (
    <header className="w-full min-w-0 h-14 shrink-0 border-b border-[var(--color-border)] bg-[var(--color-surface)]">
      <div data-fit="compact" className="group flex items-center w-max min-w-full h-full gap-2 px-3 data-[fit=compact]:gap-0.5 data-[fit=compact]:px-1 [&_:focus-visible]:outline-2 [&_:focus-visible]:outline-[var(--color-accent)]">
        <span title={t("app.name") + " v" + version} className="flex items-center gap-2 font-bold tracking-tight shrink-0 group-data-[fit=compact]:hidden">
          <StudioMark size={20} className="rounded-[5px] shadow-[0_0_10px_color-mix(in_oklab,var(--color-accent)_30%,transparent)]" />
          <span className="hidden group-data-[fit=full]:inline">{t("app.name")}</span>
          <span className="hidden group-data-[fit=full]:inline font-normal text-[11px] text-[var(--color-muted)] tracking-normal">v{version}</span>
        </span>
        {ready && <ModeSwitcher />}
        <StatusBar />
        <div className="flex empty:hidden whitespace-nowrap [&>span]:px-1 [&>span]:gap-1 group-data-[fit=icons]:[&>span>span:not(:last-child)]:sr-only group-data-[fit=compact]:[&>span>span:not(:last-child)]:sr-only">
          <MicIndicator />
        </div>
        <WhatsNew />
        <MoreMenu ready={ready} assistant={assistant} onVoices={() => setVoices(true)} onAssistant={() => setAssistant((open) => !open)} onNew={canStart ? startFresh : null} onHelp={() => setHelp(true)} onSettings={() => openSettingsAt("models")} />
      </div>
      {help && <HelpModal onClose={() => setHelp(false)} />}
      {voices && <VoiceLibrary onClose={() => setVoices(false)} />}
      {assistant && <AssistantPanel onClose={() => setAssistant(false)} />}
      {settings !== null && (
        <SettingsModal target={settings.target} request={settings.request} onClose={() => setSettings(null)}
          panes={{ models: <><PresetsSection /><ModelsSection /></>, cloud: keyRequest => <ModelsSection part="cloud" keyRequest={keyRequest} />, network: <ProxySection />, agent: <AgentPanel /> }} />
      )}
    </header>
  );
}
