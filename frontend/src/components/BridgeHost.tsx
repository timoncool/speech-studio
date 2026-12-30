import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import { Bot } from "lucide-react";
import { api, type JobKind } from "../lib/api";
import { followJob } from "../lib/followJob";
import en from "../locales/en.json";
import { useStore, MODES, type Mode } from "../store";
import { playSfx } from "../lib/sfx";
import { speechApi } from "../lib/speech";
import { requestOpen } from "../lib/openProject";
import { openEditor, publicEditorState } from "../lib/editorBridge";
import AgentProposals from "./performance/AgentProposals";
import TransferReview from "./voices/TransferReview";
import PronunciationRequests from "./speech/PronunciationRequests";
import { watchPronunciation, type Card } from "../lib/pronunciationRequests";
import { PRONUNCIATION_REVIEW } from "../lib/mcpBridge";
import { usePerformanceReview } from "../lib/performance/proposals";
import { AGENT_ACTION, JOBS_CHANGED, bridgeError, isMine, boolArg, numberArg, settle, takeArgs, textArg, useBridgeCommand, type BridgeArgs, type ChangeNotice } from "../lib/mcpBridge";

let voiceSample: { name: string; audio: HTMLAudioElement } | null = null;
let voiceVolume = 1;

const stopVoiceSample = () => {
  voiceSample?.audio.pause();
  voiceSample = null;
};


// Команды агента, которые пользователь видит подписью «Агент: …» (что только смотрит — не показываем).
const SHOWN = ["screenshot", "click", "type", "select", "press_key", "scroll", "navigate", "open_settings", "open_help", "editor_open", "editor_select", "player_play", "player_pause", "player_seek", "player_set"] as const;
type Shown = (typeof SHOWN)[number];

function actionLabel(t: TFunction<"t">, command: string, args: BridgeArgs): string | null {
  if (!(SHOWN as readonly string[]).includes(command)) return null;
  if (command === "navigate") {
    const view = args.view;
    return typeof view === "string" && (MODES as readonly string[]).includes(view) ? t("bridge.do.navigate", { name: t(`modes.${view as Mode}`) }) : null;
  }
  const name = typeof args.text === "string" ? args.text : "";
  const named = ["click", "type", "select"].includes(command);
  if (named && !name) return null;
  return t(`bridge.do.${command as Shown}`, { name });
}

// Продолжение джобы не знает заранее, какую джобу продолжит.
const jobLabel = (t: TFunction<"t">, kind: string | undefined): string =>
  kind === "resume" ? t("bridge.job.resume") : kind !== undefined && kind in en.jobs.kind ? t(`jobs.kind.${kind as JobKind}`) : t("bridge.job.other");

// Окно для агента на уровне приложения: режимы, сообщения пользователю, подпись к каждому действию агента и
// прогресс джоб, которые агент запустил мимо окна.
export default function BridgeHost() {
  const { t } = useTranslation();
  const [shown, setShown] = useState<{ key: number; text: string; tone: "agent" | "info" | "success" | "error" } | null>(null);

  useEffect(() => {
    if (!shown) return;
    const timer = window.setTimeout(() => setShown(null), shown.tone === "agent" ? 2600 : 6000);
    return () => window.clearTimeout(timer);
  }, [shown]);

  const observers = useRef(new Map<string, { controller: AbortController; retry?: () => void }>());
  useEffect(() => {
    const active = observers.current;
    return () => {
      for (const { controller } of active.values()) controller.abort();
      active.clear();
    };
  }, []);

  useEffect(() => {
    const onAction = (e: Event) => {
      const { command, args } = (e as CustomEvent<{ command: string; args: BridgeArgs }>).detail;
      const text = actionLabel(t, command, args);
      if (text) setShown({ key: Date.now(), text, tone: "agent" });
    };
    const onJob = (e: Event) => {
      const notice = (e as CustomEvent<ChangeNotice>).detail;
      const id = notice.job_id;
      if (isMine(notice) || !id || useStore.getState().terminalJobs.has(id)) return;
      const existing = observers.current.get(id);
      if (existing) {
        existing.retry?.();
        return;
      }
      const controller = new AbortController();
      const entry: { controller: AbortController; retry?: () => void } = { controller };
      observers.current.set(id, entry);
      const kind = notice.kind && notice.kind in en.jobs.kind ? notice.kind as JobKind : undefined;
      let attempt = 0;
      const observe = (allowRetry: boolean) => {
        const current = ++attempt;
        void followJob(id, kind, {
          signal: controller.signal, agentLabel: jobLabel(t, notice.kind), pid: notice.pid ?? notice.project_id ?? undefined,
          retryBridge: shared => {
            if (!shared && !allowRetry) return;
            const resume = () => {
              if (entry.retry !== resume || controller.signal.aborted) return;
              window.clearTimeout(timer);
              entry.retry = undefined;
              observe(shared);
            };
            // The editor's discovery opens the shared stream. Only a solo retry needs a timer.
            const timer = shared ? undefined : window.setTimeout(resume, 5000);
            entry.retry = resume;
            return { resume, cancel: () => {
              window.clearTimeout(timer);
              if (entry.retry === resume && observers.current.get(id) === entry) observers.current.delete(id);
            } };
          },
        }).finally(() => {
          if (attempt === current && !entry.retry && observers.current.get(id) === entry) observers.current.delete(id);
        });
      };
      observe(true);
    };
    window.addEventListener(AGENT_ACTION, onAction);
    window.addEventListener(JOBS_CHANGED, onJob);
    return () => {
      window.removeEventListener(AGENT_ACTION, onAction);
      window.removeEventListener(JOBS_CHANGED, onJob);
    };
  }, [t]);

  useBridgeCommand("navigate", (args) => {
    takeArgs("ui_navigate", args, ["view"]);
    const view = textArg("ui_navigate", args, "view");
    if (!view || !(MODES as readonly string[]).includes(view)) throw bridgeError("bad_value", { command: "ui_navigate", field: "view", expected: MODES.join(" or ") });
    const s = useStore.getState();
    if (s.stage !== "ready") throw bridgeError("bad_value", { command: "ui_navigate", field: "view", expected: `the studio to be past ${s.stage}` });
    s.setMode(view as Mode);
    return { screen: view };
  });

  useBridgeCommand("editor_open", async (args) => {
    takeArgs("editor_open", args, ["pid"]);
    const pid = textArg("editor_open", args, "pid");
    if (!pid) throw bridgeError("missing", { command: "editor_open", field: "pid" });
    const s = useStore.getState();
    if (s.stage !== "ready") throw bridgeError("bad_value", { command: "editor_open", field: "pid", expected: `the studio to be past ${s.stage}` });
    const card = (await speechApi.list()).projects.find((p) => p.pid === pid);
    if (!card) throw bridgeError("no_project", { pid, reason: "there is no such project" });
    const mode: Mode = card.kind === "listening" ? "listening" : "speech";
    s.setMode(mode);
    requestOpen(mode, pid);
    return { opened: pid, kind: mode, name: card.name };
  });

  useBridgeCommand("editor_state", (args) => {
    takeArgs("editor_state", args, []);
    const editor = openEditor();
    return { mode: useStore.getState().mode, open: editor ? { kind: editor.kind, pid: editor.pid, ...publicEditorState(editor.state()) } : null };
  });

  useBridgeCommand("editor_select", (args) => {
    takeArgs("editor_select", args, ["id"]);
    const id = textArg("editor_select", args, "id");
    if (!id) throw bridgeError("missing", { command: "editor_select", field: "id" });
    const editor = openEditor();
    if (!editor) throw bridgeError("no_screen", { command: "editor_select" });
    if (!editor.select(id)) throw bridgeError("no_line", { id });
    return { selected: id, pid: editor.pid };
  });

  useBridgeCommand("editor_propose_edits", (args) => {
    const command = "editor_propose_edits";
    takeArgs(command, args, ["plan_id", "editor_token", "base_rev", "edits"]);
    const invalid = bridgeError("failed", { command, reason: "invalid_edit_proposal" });
    const plan_id = textArg(command, args, "plan_id");
    const editor_token = textArg(command, args, "editor_token");
    const base_rev = numberArg(command, args, "base_rev");
    if (!plan_id?.trim() || !editor_token?.trim() || base_rev === undefined || !Number.isSafeInteger(base_rev)
      || base_rev < 0 || !Array.isArray(args.edits) || !args.edits.length) throw invalid;
    const edits = args.edits.map(item => {
      if (!item || typeof item !== "object" || Array.isArray(item)) throw invalid;
      const edit = takeArgs(command, item, ["chapter_id", "block_id", "start", "end", "before", "after"]);
      const chapter_id = textArg(command, edit, "chapter_id");
      const block_id = textArg(command, edit, "block_id");
      const start = numberArg(command, edit, "start");
      const end = numberArg(command, edit, "end");
      const before = textArg(command, edit, "before");
      const after = textArg(command, edit, "after");
      if (!chapter_id?.trim() || !block_id?.trim() || start === undefined || end === undefined
        || !Number.isSafeInteger(start) || !Number.isSafeInteger(end) || start < 0 || start >= end
        || before === undefined || after === undefined || before === after || Array.from(before).length !== end - start) throw invalid;
      return { chapter_id, block_id, start, end, before, after };
    });
    const editor = openEditor();
    if (editor?.kind !== "speech") throw bridgeError("no_screen", { command });
    const state = publicEditorState(editor.state());
    if (!editor.proposeEdits || state.editor_token === undefined || state.base_rev === undefined) {
      throw bridgeError("failed", { command, reason: "edit_proposal_unavailable" });
    }
    if (state.editor_token !== editor_token || state.base_rev !== base_rev) {
      throw bridgeError("failed", { command, reason: "stale_edit_proposal" });
    }
    const receipt = editor.proposeEdits({ plan_id, editor_token, base_rev, edits });
    if (receipt.plan_id !== plan_id || receipt.status !== "pending" || receipt.count !== edits.length) throw invalid;
    // The bridge's default projection only forwards text; send just the verified receipt.
    return { text: JSON.stringify({ plan_id, status: receipt.status, count: receipt.count }) };
  });

  useBridgeCommand("player_state", (args) => {
    takeArgs("player_state", args, []);
    const editor = openEditor();
    const voice = voiceSample && !voiceSample.audio.paused ? { name: voiceSample.name, position: voiceSample.audio.currentTime, duration: Number.isFinite(voiceSample.audio.duration) ? voiceSample.audio.duration : null } : null;
    return { voice, editor: editor ? { kind: editor.kind, pid: editor.pid, ...editor.player.state() } : null };
  });

  useBridgeCommand("player_play", async (args) => {
    takeArgs("player_play", args, ["id", "on", "from", "voice", "take"]);
    const voice = textArg("player_play", args, "voice");
    const id = textArg("player_play", args, "id");
    const from = numberArg("player_play", args, "from");
    const take = numberArg("player_play", args, "take");
    if (args.on !== undefined && typeof args.on !== "boolean") throw bridgeError("bad_value", { command: "player_play", field: "on", expected: "true or false" });
    const editor = openEditor();
    if (voice) {
      editor?.player.pause();
      stopVoiceSample();
      const audio = new Audio(api.voiceSampleUrl(voice));
      audio.volume = voiceVolume;
      voiceSample = { name: voice, audio };
      audio.onended = () => { if (voiceSample?.audio === audio) voiceSample = null; };
      try {
        await audio.play();
      } catch {
        voiceSample = null;
        throw bridgeError("failed", { command: "player_play", reason: "the voice sample does not play" });
      }
      return { playing: { voice } };
    }
    if (!editor) throw bridgeError("no_screen", { command: "player_play" });
    stopVoiceSample();
    editor.player.play({ id, on: args.on as boolean | undefined, from, take });
    await settle();
    return { playing: editor.player.state() };
  });

  useBridgeCommand("player_pause", async (args) => {
    takeArgs("player_pause", args, []);
    stopVoiceSample();
    const editor = openEditor();
    if (!editor) return { playing: false };
    editor.player.pause();
    await settle();
    return editor.player.state();
  });

  useBridgeCommand("player_seek", async (args) => {
    takeArgs("player_seek", args, ["seconds"]);
    const seconds = numberArg("player_seek", args, "seconds");
    if (seconds === undefined) throw bridgeError("missing", { command: "player_seek", field: "seconds" });
    if (voiceSample && !voiceSample.audio.paused) {
      voiceSample.audio.currentTime = Math.max(0, seconds);
      return { voice: voiceSample.name, position: voiceSample.audio.currentTime };
    }
    const editor = openEditor();
    if (!editor) throw bridgeError("no_screen", { command: "player_seek" });
    editor.player.seek(Math.max(0, seconds));
    await settle();
    return editor.player.state();
  });

  useBridgeCommand("player_set", async (args) => {
    takeArgs("player_set", args, ["volume", "rate", "loop"]);
    const volume = numberArg("player_set", args, "volume");
    const rate = numberArg("player_set", args, "rate");
    const loop = boolArg("player_set", args, "loop");
    if (volume !== undefined && (volume < 0 || volume > 1)) throw bridgeError("bad_value", { command: "player_set", field: "volume", expected: "between 0 and 1" });
    if (volume !== undefined) {
      voiceVolume = volume;
      if (voiceSample) voiceSample.audio.volume = volume;
    }
    const editor = openEditor();
    if (!editor) {
      if (rate !== undefined || loop !== undefined) throw bridgeError("no_screen", { command: "player_set" });
      return { volume: voiceVolume };
    }
    editor.player.set({ volume, rate, loop });
    await settle();
    return editor.player.state();
  });

  useBridgeCommand("notify", (args) => {
    takeArgs("ui_notify", args, ["text", "tone"]);
    const text = (textArg("ui_notify", args, "text") ?? "").trim();
    if (!text) throw bridgeError("missing", { command: "ui_notify", field: "text" });
    const tone = textArg("ui_notify", args, "tone") ?? "info";
    if (tone !== "info" && tone !== "success" && tone !== "error") throw bridgeError("bad_value", { command: "ui_notify", field: "tone", expected: "info, success or error" });
    useStore.getState().pushActivity(text, tone === "error" ? "error" : tone === "success" ? "done" : "agent");
    playSfx(tone === "error" ? "error" : tone === "success" ? "success" : "notify");
    setShown({ key: Date.now(), text, tone });
    return { shown: true };
  });

  const speech = useStore(state => state.mode === "speech" && state.stage === "ready");
  const proposal = usePerformanceReview();
  const [card, setCard] = useState<Card>();
  const inbox = useRef<ReturnType<typeof watchPronunciation> | undefined>(undefined);
  useEffect(() => {
    const watcher = watchPronunciation(setCard);
    inbox.current = watcher;
    return () => {
      inbox.current = undefined;
      watcher.stop();
    };
  }, []);
  useBridgeCommand(PRONUNCIATION_REVIEW, () => inbox.current?.tick());
  if (card || proposal) return <>
    {proposal && <AgentProposals key={proposal.id} row={proposal} />}
    {card && <PronunciationRequests key={card.code} card={card} />}
  </>;
  const ring = shown?.tone === "error" ? "border-[var(--color-warn)]" : "border-[var(--color-accent)]";
  return (
    <>
    {speech && !shown && <TransferReview />}
    {shown && <div key={shown.key} role="status" aria-live="polite"
      className={`fixed bottom-24 right-4 z-[80] pointer-events-none max-w-[min(calc(100vw-2rem),560px)] inline-flex items-center gap-2 px-3.5 py-1.5 rounded-full border ${ring} bg-[var(--color-surface)] shadow-xl text-[12px] text-[var(--color-text)] anim-pop`}>
      <Bot size={14} className="text-[var(--color-accent)] shrink-0" />
      <span className="font-semibold shrink-0">{t("bridge.agent")}</span>
      <span className="truncate">{shown.text}</span>
    </div>}
    </>
  );
}
