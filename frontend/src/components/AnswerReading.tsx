import { createContext, useContext, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { Square, Volume2 } from "lucide-react";
import { type ChatEntry, useChatStore } from "../lib/chat";
import { subscribeEngines } from "../lib/engines";
import { onLiveEvents } from "../lib/livePlayback";
import { sameSpeechProfile, speechApi } from "../lib/speech";
import { talkApi, type ReadingRoute } from "../lib/talk";
import { useTalkPrefs } from "../lib/talkPrefs";

const local = new Set(["supertonic", "qwen3-tts", "qwen3-tts-ru", "drama3", "higgs", "voxcpm2", "audio8"]);
type Mode = Parameters<typeof talkApi.startReading>[0];
type Job = { entry: ChatEntry; session?: string; timer?: number };
type Status = "starting" | "waiting" | "stopped" | "finished" | "failed";
type Controls = {
  engine: string | null;
  status: { id: string; state: Status } | null;
  toggle: (entry: ChatEntry, mode: Mode) => void;
};
const Reading = createContext<Controls | null>(null);

async function localVoice(): Promise<ReadingRoute | null> {
  const [voice, catalog] = await Promise.all([talkApi.voice(), speechApi.engines()]);
  const engine = voice.engine === "" ? "qwen3-tts" : voice.engine;
  if (!local.has(engine) || !catalog.engines.some(item => item.id === engine && item.unavailable === null)
    || (voice.voice !== null && typeof voice.voice !== "string")) return null;
  return { engine, default_engine: voice.engine === "", voice: voice.voice, model_profile: voice.params?.model_profile ?? null };
}

function matches(route: ReadingRoute, current: ReadingRoute | null) {
  return current?.engine === route.engine && current.default_engine === route.default_engine &&
    current.voice === route.voice && sameSpeechProfile(current.model_profile, route.model_profile);
}

export function AnswerReadings({ children }: { children: ReactNode }) {
  const { t } = useTranslation();
  const [route, setRoute] = useState<ReadingRoute | null>();
  const [status, setStatus] = useState<Controls["status"]>(null);
  const [stopFailed, setStopFailed] = useState(false);
  const active = useRef<Job | null>(null);
  const { muted, volume } = useTalkPrefs();
  const enabled = useChatStore(s => s.entries.some(entry => entry.role === "assistant" && entry.text.trim()));

  async function retire(job: Job) {
    if (active.current === job) active.current = null;
    window.clearTimeout(job.timer);
    if (!job.session) return true;
    try {
      await talkApi.stopReading(job.session);
      return true;
    } catch {
      setStopFailed(true);
      return false;
    }
  }

  useLayoutEffect(() => {
    const unsubscribe = useChatStore.subscribe(({ entries, recipient }, previous) => {
      const job = active.current;
      if (job && (recipient !== previous.recipient || !entries.includes(job.entry))) {
        void retire(job);
        setStatus(null);
      }
    });
    return () => {
      unsubscribe();
      if (active.current) void retire(active.current);
    };
  }, []);

  useEffect(() => {
    if (!enabled) return;
    let version = 0;
    const refresh = () => {
      const current = ++version;
      setRoute(undefined);
      localVoice().then(
        value => { if (current === version) setRoute(value); },
        () => { if (current === version) setRoute(null); },
      );
    };
    refresh();
    const unsubscribe = subscribeEngines(refresh);
    const off = onLiveEvents(event => {
      if (event.kind === "chosen") refresh();
    });
    return () => {
      version++;
      unsubscribe();
      off();
    };
  }, [enabled]);

  async function toggle(entry: ChatEntry, mode: Mode) {
    const previous = active.current;
    if (previous?.entry === entry) {
      setStatus({ id: entry.id, state: "stopped" });
      await retire(previous);
      return;
    }
    if (!route || !useChatStore.getState().entries.includes(entry)) return;
    const job: Job = { entry };
    active.current = job;
    const show = (state: Status) => setStatus({ id: entry.id, state });
    show("starting");
    try {
      if (previous && !await retire(previous)) throw new Error("stop");
      if (active.current !== job) return;
      if (!matches(route, await localVoice())) throw new Error("voice");
      if (active.current !== job) return;
      const started = await talkApi.startReading(mode, route);
      if (typeof started.session !== "string" || !/^[a-zA-Z0-9_-]+$/.test(started.session)) throw new Error("session");
      const session = job.session = started.session;
      if (active.current !== job) {
        await retire(job);
        return;
      }
      if (started.local_reading !== true || started.engine !== route.engine || started.voice !== route.voice ||
        !matches(route, await localVoice())) throw new Error("voice");
      if (active.current !== job) return;
      await talkApi.readText(session, entry.text);
      if (active.current !== job) return;
      show("waiting");
      const poll = async () => {
        try {
          const result = await talkApi.session(session);
          if (active.current !== job) return;
          if (result.session !== session || result.phrases.some(p => p.state === "failed")) throw new Error("session");
          if (result.phrases.some(p => p.state === "interrupted" || p.played?.status === "interrupted")) {
            show("stopped");
            await retire(job);
          } else if (!result.open && !result.phrases.length) {
            throw new Error("empty");
          } else if (!result.open && result.phrases.every(p => p.state === "said" && p.played?.status === "complete")) {
            active.current = null;
            show("finished");
          } else {
            job.timer = window.setTimeout(poll, 1000);
          }
        } catch {
          if (active.current !== job) return;
          show("failed");
          await retire(job);
        }
      };
      job.timer = window.setTimeout(poll, 1000);
    } catch {
      if (active.current !== job) return;
      show("failed");
      await retire(job);
    }
  }

  const engine = route === undefined ? null : route?.engine ?? "";
  return (
    <Reading.Provider value={{ engine: muted || volume <= 0 ? "" : engine, status, toggle }}>
      {stopFailed && <p role="alert" className="text-[11px] text-[var(--color-warn)]">{t("idea14.stopFailed")}</p>}
      {children}
    </Reading.Provider>
  );
}

export function AnswerReading({ entry }: { entry: ChatEntry }) {
  const { t } = useTranslation();
  const { engine, status, toggle } = useContext(Reading)!;
  const [mode, setMode] = useState<Mode>("markdown");
  const state = status?.id === entry.id ? status.state : null;
  const running = state === "starting" || state === "waiting";
  return (
    <div className="flex flex-wrap items-center gap-1.5 text-[11px]">
      <select aria-label={t("idea14.mode")} value={mode} disabled={running}
        onChange={e => setMode(e.target.value as Mode)}
        className="min-w-0 max-w-full rounded-md border border-[var(--color-border)] bg-[var(--color-surface-2)] p-1">
        <option value="markdown">{t("idea14.markdown")}</option>
        <option value="literal">{t("idea14.literal")}</option>
      </select>
      <button type="button" disabled={!running && !engine} onClick={() => toggle(entry, mode)}
        className="inline-flex items-center gap-1 rounded-md border border-[var(--color-border)] p-1 hover:border-[var(--color-accent)] disabled:opacity-50">
        {running ? <Square size={13} aria-hidden /> : <Volume2 size={13} aria-hidden />}
        {t(running ? "idea14.stop" : "idea14.play")}
      </button>
      <span role={state === "failed" ? "alert" : "status"} className={state === "failed" ? "text-[var(--color-warn)]" : "text-[var(--color-muted)]"}>
        {state ? t(`idea14.${state}`) : engine === null ? t("idea14.checking") : engine ? t("idea14.ready", { engine }) : t("idea14.unavailable")}
      </span>
    </div>
  );
}
