import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { AudioLines, ChevronUp, Pause, Play, SendHorizontal, Square, Volume2, VolumeX, X } from "lucide-react";
import { byPerson, personOnly } from "../../lib/person";
import { named } from "../../lib/a11y";
import { api, BASE, slot, type Selection } from "../../lib/api";
import { PROJECT_CHANGED, ROLE_CHANGED, SETTINGS_CHANGED, useChanged } from "../../lib/mcpBridge";
import { voiceGateApi } from "../../lib/voiceGate";
import { aloudPlayback, onLiveEvents } from "../../lib/livePlayback";
import { talkApi } from "../../lib/talk";
import { liveAvailable, liveBinding, liveRoutes, type LiveInput } from "../../lib/liveModel";
import ProfileSlot from "../ProfileSlot";
import type { ModelRoute } from "../../lib/modelRoutes";
import { errorText } from "../../lib/voices";
import LevelMeter from "./LevelMeter";
import TalkSettingsPanel, { type SettingsTab } from "./TalkSettingsPanel";
import VoicePicker from "../speech/VoicePicker";
import TalkManner from "./TalkManner";
import OwnParams from "../speech/OwnParams";
import { useEngines } from "../../lib/engines";
import type { EngineCaps, ParamSpec, SpeechParams } from "../../lib/speech";
import type { TalkVoice } from "../../lib/talk";
import { setTalkPrefs, talkPrefs, useTalkPrefs } from "../../lib/talkPrefs";
import { asrLanguageChoices } from "../../lib/asrLanguageChoices";
import Hint, { Tip } from "../Hint";
import type { useTalk } from "./useTalk";

type Talk = ReturnType<typeof useTalk>;

/** The recognisers that hear a conversation as it goes: the local ones. */
const LIVE_ASR = ["", "parakeet", "nemotron", "gigaam", "whisper"] as const;

const round_ = "grid place-items-center rounded-full transition-colors focus-visible:outline-2 focus-visible:outline-[var(--color-accent)] disabled:opacity-40";
const quiet = "border border-[var(--color-border)] bg-[var(--color-surface)] hover:border-[var(--color-accent)]";

/** The speakers the browser can play on; names come only once the page may use a microphone. */
function useDevices() {
  const [devices, setDevices] = useState<string[] | null>(null);
  const [speakers, setSpeakers] = useState<MediaDeviceInfo[] | null>(null);
  const [inputError, setInputError] = useState<string | null>(null);
  const [outputError, setOutputError] = useState<string | null>(null);
  const generation = useRef(0);
  const look = useCallback(() => {
    const id = ++generation.current;
    api.recordDevices().then(result => {
      if (id !== generation.current) return;
      setDevices(result.devices);
      setInputError(null);
    }, (e: unknown) => { if (id === generation.current) setInputError(errorText(e)); });
    navigator.mediaDevices?.enumerateDevices?.().then(all => {
      if (id !== generation.current) return;
      setSpeakers(all.filter(d => d.kind === "audiooutput"));
      setOutputError(null);
    }, (e: unknown) => { if (id === generation.current) setOutputError(errorText(e)); });
  }, []);
  useEffect(() => {
    look();
    navigator.mediaDevices?.addEventListener("devicechange", look);
    return () => {
      generation.current++;
      navigator.mediaDevices?.removeEventListener("devicechange", look);
    };
  }, [look]);
  return { devices, speakers, inputError, outputError, look };
}

type Sinkable = AudioContext & { setSinkId?: (id: string) => Promise<void> };

/** Plays a test on the chosen speaker at the agent's volume, and how loud it plays: a chime, or what the microphone
 * test heard. */
class SpeakerTest {
  private ctx: Sinkable | null = null;
  private meter: AnalyserNode | null = null;
  private gain: GainNode | null = null;
  private element: HTMLAudioElement | null = null;

  private async open(output: string, volume: number) {
    this.ctx ??= new AudioContext() as Sinkable;
    if (!this.meter) {
      this.meter = this.ctx.createAnalyser();
      this.meter.fftSize = 1024;
      this.gain = this.ctx.createGain();
      this.meter.connect(this.gain).connect(this.ctx.destination);
    }
    if (this.gain) this.gain.gain.value = volume;
    const ctx = this.ctx;
    if (ctx.setSinkId) await ctx.setSinkId(output);
    if (ctx === this.ctx && ctx.state === "suspended") await ctx.resume();
    return ctx;
  }

  async chime(output: string, volume: number) {
    const ctx = await this.open(output, volume);
    if (ctx !== this.ctx) return;
    const start = ctx.currentTime;
    [523.25, 659.25, 783.99].forEach((hz, i) => {
      const tone = ctx.createOscillator();
      const env = ctx.createGain();
      tone.frequency.value = hz;
      env.gain.setValueAtTime(0, start + i * 0.18);
      env.gain.linearRampToValueAtTime(0.5, start + i * 0.18 + 0.02);
      env.gain.exponentialRampToValueAtTime(0.001, start + i * 0.18 + 0.6);
      tone.connect(env).connect(this.meter as AnalyserNode);
      tone.start(start + i * 0.18);
      tone.stop(start + i * 0.18 + 0.65);
    });
  }

  async play(url: string, output: string, volume: number): Promise<void> {
    const ctx = await this.open(output, volume);
    if (ctx !== this.ctx) return;
    this.element?.pause();
    const element = new Audio(url);
    element.crossOrigin = "anonymous";
    this.element = element;
    ctx.createMediaElementSource(element).connect(this.meter as AnalyserNode);
    await new Promise<void>((done, reject) => {
      element.onended = element.onpause = () => done();
      element.onerror = () => reject(element.error);
      element.play().catch(reject);
    });
  }

  peak(): number {
    if (!this.meter) return 0;
    const data = new Float32Array(this.meter.fftSize);
    this.meter.getFloatTimeDomainData(data);
    let peak = 0;
    for (const v of data) peak = Math.max(peak, Math.abs(v));
    return peak;
  }

  close() {
    this.element?.pause();
    void this.ctx?.close();
    this.ctx = null;
    this.element = null;
    this.meter = null;
    this.gain = null;
  }
}

/** An engine's own sampling, what a voice without settings of its own speaks with. */
function engineDefaults(caps: EngineCaps): SpeechParams {
  const of = (key: ParamSpec["key"], fallback: number) => caps.params.find((p) => p.key === key)?.default ?? fallback;
  return { temperature: of("temperature", 0.7), top_k: of("top_k", 50), top_p: of("top_p", 0.95), seed_mode: caps.seed_modes[0] ?? "random", seed: 0, max_tokens: of("max_tokens", 0), steps: of("steps", 8), speed: of("speed", 1) };
}

/** The voice agents speak with when they give none, as a project's voice is set: engine, voice of the library and the
 * engine's sampling. */
export function VoiceTab() {
  const { t } = useTranslation();
  const engines = useEngines();
  const [chosen, setChosen] = useState<TalkVoice | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const generation = useRef(0);
  const [pending, setPending] = useState(false);
  const read = useCallback(() => {
    const id = ++generation.current;
    talkApi.voice().then(voice => {
      if (id !== generation.current) return;
      setChosen(voice);
      setProblem(null);
      setPending(false);
    }, (e: unknown) => {
      if (id !== generation.current) return;
      setChosen(previous => previous?.manner === undefined ? previous : {
        engine: previous.engine, voice: previous.voice, params: previous.params, manner: null, mannerReason: "unavailable",
      });
      setPending(false);
      setProblem(errorText(e));
    });
  }, []);
  const refresh = () => {
    setPending(true);
    read();
  };
  useChanged(ROLE_CHANGED, refresh);
  useChanged(PROJECT_CHANGED, notice => {
    if (chosen?.mannerScope && (!notice.pid || notice.pid === chosen.mannerScope.projectId)) refresh();
  });
  useEffect(() => {
    read();
    const unsubscribe = onLiveEvents((ev) => { if (ev.kind === "chosen") read(); });
    return () => { generation.current++; unsubscribe(); };
  }, [read]);
  const save = ({ engine, voice, params }: TalkVoice) => {
    const id = ++generation.current;
    setPending(true);
    talkApi.setVoice({ engine, voice, params }).then(saved => {
      if (generation.current !== id) return;
      setChosen(saved);
      setProblem(null);
      setPending(false);
      if (chosen?.manner !== undefined) read();
    }, (e: unknown) => {
      if (generation.current !== id) return;
      setPending(false);
      setProblem(errorText(e));
    });
  };
  if (!chosen || !engines) return problem ? <p role="alert" className="text-[11px] text-[var(--color-warn)]">{problem}</p> : <p className="text-[11px] text-[var(--color-muted)]">…</p>;
  const engine = chosen.engine || "qwen3-tts";
  const caps = engines.find((e) => e.id === engine);
  const field = "w-full bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-2 py-1.5 text-[12px]";
  return (
    <fieldset disabled={pending} className="min-w-0 space-y-3">
      <label className="block space-y-1.5 text-[11px] text-[var(--color-muted)]">{t("speech.engine")}
        <select value={engine} onChange={(e) => save({ engine: e.target.value, voice: null, params: null })} className={field}>
          {engines.map((e) => <option key={e.id} value={e.id} disabled={!!e.unavailable} title={e.unavailable ?? undefined}>{e.name}</option>)}
        </select>
      </label>
      <label className="block space-y-1.5 text-[11px] text-[var(--color-muted)]">{t("speech.voice")}
        <VoicePicker value={chosen.voice} onChange={(v) => save({ ...chosen, engine, voice: v })} label={t("speech.voice")} engine={engine} className={field} />
      </label>
      {caps && <OwnParams engine={engine} value={chosen.params} inherited={engineDefaults(caps)} onChange={(p) => save({ ...chosen, engine, params: p })} label={t("talk.ownParams")} />}
      {chosen.manner !== undefined && !pending && <TalkManner voice={chosen} refresh={refresh} />}
      {problem && <p role="alert" className="text-[11px] text-[var(--color-warn)]">{problem}</p>}
    </fieldset>
  );
}

const INTERRUPT = ["agent", "always", "never"] as const;
const ECHO_GUARD = ["duplex", "gate", "text"] as const;
const TURN = ["timer", "smart_turn"] as const;
type SettingDraft = { value: string; pending?: boolean; error?: string };

/** Who stops the agent when the person speaks over it, and how long the agent has to decide. */
function InterruptSetting() {
  const { t, i18n } = useTranslation();
  const hintId = useId();
  const [sel, setSel] = useState<Selection | null>(null);
  const [drafts, setDrafts] = useState<Record<string, SettingDraft | undefined>>({});
  const [problem, setProblem] = useState<string | null>(null);
  const [gateProblem, setGateProblem] = useState<string | null>(null);
  const [enrolled, setEnrolled] = useState<boolean | null>(null);
  const generation = useRef(0);
  const writes = useRef(Promise.resolve());
  const mounted = useRef(false);
  const read = useCallback(() => {
    const id = ++generation.current;
    api.capabilities().then(c => {
      if (id !== generation.current) return;
      setSel(c.selection ?? {});
      setProblem(null);
    }, (e: unknown) => { if (id === generation.current) setProblem(errorText(e)); });
    voiceGateApi.get().then(g => {
      if (id !== generation.current) return;
      setEnrolled(g.enrolled);
      setGateProblem(null);
    }, (e: unknown) => { if (id === generation.current) setGateProblem(errorText(e)); });
  }, []);
  useChanged(SETTINGS_CHANGED, read);
  useEffect(() => {
    mounted.current = true;
    read();
    return () => { mounted.current = false; generation.current++; };
  }, [read]);
  const save = useCallback((key: string, value: string) => {
    if (drafts[key]?.pending && drafts[key].value === value) return;
    const submitted = { value, pending: true };
    setDrafts(current => ({ ...current, [key]: submitted }));
    // Serialize writes, but never hold up editing while the server confirms a snapshot.
    writes.current = writes.current.then(async () => {
      try {
        const saved = await api.setSelection(key, value);
        if (!mounted.current) return;
        setSel(current => ({ ...current, [key]: saved[key] }));
        setDrafts(current => current[key] === submitted ? { ...current, [key]: undefined } : current);
        read();
      } catch (e) {
        const error = errorText(e);
        setDrafts(current => current[key] === submitted ? { ...current, [key]: { value, error } } : current);
      }
    });
  }, [drafts, read]);
  const labels: Record<string, string> = {
    live_interrupt: t("talk.interrupt"),
    live_interrupt_ms: t("talk.interruptMs"),
    live_echo_guard: t("talk.echoGuard"),
    live_turn: t("talk.turn"),
    live_turn_threshold: t("turnLevel.label"),
  };
  const readError = (problem || gateProblem) && <div role="alert" className="text-[11px] text-[var(--color-warn)]">
    {problem} {gateProblem} <button type="button" className={small} onClick={read}>{t("turnLevel.retry")}</button>
  </div>;
  if (!sel) return readError;
  const valueOf = (key: string) => drafts[key]?.value ?? slot(sel, key);
  const mode = valueOf("live_interrupt") ?? "";
  const guard = valueOf("live_echo_guard") ?? "";
  const threshold = valueOf("live_turn_threshold") ?? "50";
  const invalid = !/^\d+$/.test(threshold) || Number(threshold) > 100;
  const numberEvents = (key: string) => {
    const draft = drafts[key];
    const commit = () => {
      if (!draft || draft.pending || draft.error) return;
      if (key === "live_turn_threshold" && invalid) return;
      save(key, key === "live_turn_threshold" ? String(Number(draft.value)) : draft.value);
    };
    return {
      onChange: (e: React.ChangeEvent<HTMLInputElement>) => {
        const value = e.target.value;
        setDrafts(current => ({ ...current, [key]: { value } }));
      },
      onBlur: commit,
      onKeyDown: (e: React.KeyboardEvent<HTMLInputElement>) => { if (e.key === "Enter") commit(); },
    };
  };
  const field = "w-full bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-2 py-1.5 text-[12px]";
  const label = "block space-y-1.5 text-[11px] text-[var(--color-muted)]";
  return (
    <div className="space-y-3 border-t border-[var(--color-border)] pt-3">
      <label className={label}>
        <span className="flex items-center gap-1">{t("talk.interrupt")} <Hint text={t("talk.interruptHint")} /></span>
        <select value={mode} onChange={(e) => save("live_interrupt", e.target.value)} className={field}>
          {INTERRUPT.map((m) => <option key={m} value={m}>{t(`talk.interrupt_${m}`)}</option>)}
        </select>
      </label>
      {mode === "agent" && (
        <label className={label}>{t("talk.interruptMs")}
          <input type="number" min={200} max={10000} step={100} value={valueOf("live_interrupt_ms") ?? ""}
            {...numberEvents("live_interrupt_ms")} className={field} />
        </label>
      )}
      <label className={label}>
        <span className="flex items-center gap-1">{t("talk.echoGuard")} <Hint text={t("talk.echoGuardHint")} /></span>
        <select value={guard} onChange={(e) => save("live_echo_guard", e.target.value)} className={field}>
          {ECHO_GUARD.map((g) => <option key={g} value={g}>{t(`talk.echoGuard_${g}`)}</option>)}
        </select>
      </label>
      {guard === "gate" && enrolled === false && <p className="text-[11px] text-[var(--color-warn)]">{t("talk.echoGuardNoOwner")}</p>}
      <div className={label}>
        <span className="flex items-center gap-1">
          <label htmlFor={hintId + "-input"}>{t("turnLevel.label")}</label>
          <Hint text={t("turnLevel.hint")} />
        </span>
        <span id={hintId} className="sr-only">{t("turnLevel.hint")}</span>
        <div className="flex flex-wrap items-center gap-2">
          <input id={hintId + "-input"} type="number" min={0} max={100} step={1} required value={threshold}
            aria-invalid={invalid} aria-describedby={invalid ? hintId + " " + hintId + "-error" : hintId}
            {...numberEvents("live_turn_threshold")} className={field + " flex-1 basis-16"} />
          <button type="button" className={small} onMouseDown={e => e.preventDefault()}
            onClick={() => save("live_turn_threshold", "50")}>
            {t("turnLevel.reset", { value: (0.5).toLocaleString(i18n.language, { style: "percent" }) })}
          </button>
        </div>
        {invalid && <p id={hintId + "-error"} role="alert" className="text-[var(--color-warn)]">{t("turnLevel.invalid")}</p>}
      </div>
      <label className={label}>
        <span className="flex items-center gap-1">{t("talk.turn")} <Hint text={t("talk.turnHint")} /></span>
        <select value={valueOf("live_turn") ?? ""} onChange={(e) => save("live_turn", e.target.value)} className={field}>
          {TURN.map((m) => <option key={m} value={m}>{t(`talk.turn_${m}`)}</option>)}
        </select>
      </label>
      {readError}
      {Object.entries(drafts).map(([key, draft]) => draft?.error && (
        <div key={key} role="alert" className="text-[11px] text-[var(--color-warn)]">
          {labels[key]}: {draft.error} <button type="button" className={small} onClick={() => save(key, draft.value)}>{t("turnLevel.retry")}</button>
        </div>
      ))}
    </div>
  );
}

const small = "min-h-9 max-w-full rounded-md border border-[var(--color-border)] px-2 py-1 text-[11px] text-[var(--color-text)] hover:border-[var(--color-accent)] disabled:opacity-40";

// The API has no recording id. Keep the window's slot across unmounts until even a late start has been stopped.
let micTestBusy = false;

function InputLevel({ enabled }: { enabled: boolean }) {
  const { t } = useTranslation();
  const peak = useRef(0);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    if (!enabled) return;
    let disposed = false;
    let timer: number;
    const poll = async () => {
      try {
        const sample = await talkApi.level();
        if (disposed) return;
        peak.current = sample.level;
        setError(null);
      } catch (e) {
        if (disposed) return;
        peak.current = 0;
        setError(errorText(e));
      }
      timer = window.setTimeout(poll, 50);
    };
    void poll();
    return () => {
      disposed = true;
      window.clearTimeout(timer);
      peak.current = 0;
    };
  }, [enabled]);
  return <>
    <LevelMeter peak={() => peak.current} label={t("talk.inputLevel")} />
    {enabled && error && <p role="alert" className="text-warn">{error}</p>}
  </>;
}

function MicTest({ device, output, canReplay, onProblem }: {
  device: string;
  output: string;
  canReplay: boolean;
  onProblem: (message: string | null) => void;
}) {
  const { t } = useTranslation();
  const [phase, setPhase] = useState<"idle" | "starting" | "recording" | "stopping" | "playing">("idle");
  const finish = useRef<((replay: boolean) => void) | null>(null);
  const player = useRef<SpeakerTest | null>(null);

  useLayoutEffect(() => () => {
    finish.current?.(false);
    finish.current = null;
    player.current?.close();
  }, []);

  async function start() {
    if (micTestBusy) {
      onProblem(t("talk.testBusy"));
      return;
    }
    micTestBusy = true;
    onProblem(null);
    setPhase("starting");
    const stopped = new Promise<boolean>((resolve) => { finish.current = resolve; });
    try {
      const result = await talkApi.micTest(device);
      if (result.testing !== true) throw new Error(t("talk.testFailed"));
      if (finish.current) setPhase("recording");
      const replay = await stopped;
      if (finish.current) setPhase("stopping");
      await talkApi.micTestStop();
      if (!finish.current || !replay) return;
      setPhase("playing");
      const prefs = talkPrefs();
      player.current = new SpeakerTest();
      await player.current.play(`${BASE}/record/test/audio?at=${Date.now()}`, output, prefs.muted ? 0 : prefs.volume);
    } catch (e) {
      if (!finish.current) console.error("[ERROR] mic test:", e);
      onProblem(errorText(e));
    } finally {
      micTestBusy = false;
      if (finish.current) {
        player.current?.close();
        player.current = null;
        finish.current = null;
        setPhase("idle");
      }
    }
  }

  const pending = phase === "starting" || phase === "stopping";
  return (
    <>
    <InputLevel enabled={phase === "recording"} />
    <p>{t("uxliveio.local")}</p>
    <div className="flex flex-wrap items-center justify-between gap-2" aria-live="polite">
      {phase === "recording" && <span>{t("talk.speakToTest")}</span>}
      <button type="button" {...personOnly(true)} className={small}
        aria-busy={pending} aria-disabled={pending || phase === "playing" || (phase === "recording" && !canReplay)}
        onClick={(event) => {
          if (!byPerson(event)) return;
          if (phase === "idle") void start();
          if (phase === "recording" && canReplay) finish.current?.(true);
        }}>
        {phase === "playing" ? t("talk.hearingBack") : phase === "recording" || phase === "stopping" ? t("talk.hearBack") : t("talk.startMicTest")}
      </button>
      {phase === "recording" && <>
        <button type="button" className={small} onClick={() => finish.current?.(false)}>{t("uxliveio.stop")}</button>
        {!canReplay && <p role="status">{t("uxliveio.checkOutput")}</p>}
      </>}
    </div>
    </>
  );
}

function TalkSettings({ talk, running, relisten, onClose, testProblem, onTestProblem }: {
  talk: Talk;
  running: boolean;
  relisten: () => void;
  onClose: () => void;
  testProblem: string | null;
  onTestProblem: (message: string | null) => void;
}) {
  const { t, i18n } = useTranslation();
  const prefs = useTalkPrefs();
  const [problem, setProblem] = useState<string | null>(null);
  const { devices, speakers, inputError, outputError, look } = useDevices();
  const [speakerError, setSpeakerError] = useState<string | null>(null);
  const [asking, setAsking] = useState(false);
  const request = useRef(0);
  const [tab, setTab] = useState<SettingsTab>("mic");
  const [studioAsr, setStudioAsr] = useState("");
  const [routes, setRoutes] = useState<ModelRoute[]>([]);
  const { active, profile, applying, chooseProfile } = talk;
  const locked = applying || (running && !active);
  const selectedAsr = active ? active.asr.route_id : profile.asr;
  const languages = asrLanguageChoices(routes, selectedAsr);
  const lang = active?.lang ?? prefs.lang;
  const supported = languages.includes(lang);
  const selectedCleanup = active ? active.cleanup?.route_id : profile.cleanup;
  const selectedTurn = active ? active.turn_route?.route_id ?? active.turn_selection : profile.turn;
  useEffect(() => {
    let disposed = false;
    liveRoutes().then(rows => { if (!disposed) setRoutes(rows); },
      (e: unknown) => { if (!disposed) setProblem(errorText(e)); });
    return () => { disposed = true; };
  }, []);
  const slot = (task: "live" | "asr" | "turn", id?: string | null) => {
    const row = routes.find(r => r.task === task && r.route_id === id);
    if (!row?.profile_slug) return null;
    const binding = liveBinding(routes, row);
    const values = (active ?? profile).settings?.[task] ?? { route_id: row.route_id, session: {}, request: {} };
    return <ProfileSlot key={row.route_id} binding={binding} values={values} allowed={!locked}
      onChange={next => void chooseProfile({
        [task === "live" ? "cleanup" : task]: row.route_id, settings: { [task]: next },
      })} />;
  };
  const options = (task: string) => routes.filter(r => r.task === task).map(route => (
    <option key={route.route_id} value={route.route_id} disabled={!liveAvailable(route, routes)}>
      {route.engine} · {route.model} · {route.planned_backend} {!liveAvailable(route, routes) && t("liveModel.unavailable")}
    </option>
  ));
  useEffect(() => { api.capabilities().then((c) => setStudioAsr(c.asr_label), (e: unknown) => setProblem(errorText(e))); }, []);
  // Parakeet takes no language: it picks one itself, so a set language does not keep words of another out
  const parakeet = prefs.asr === "parakeet" || (prefs.asr === "" && studioAsr.startsWith("Parakeet"));
  const [tester] = useState(() => new SpeakerTest());
  const outPeak = () => Math.max(tester.peak(), aloudPlayback()?.level() ?? 0);
  const canChoose = typeof AudioContext !== "undefined" && typeof (AudioContext.prototype as Sinkable).setSinkId === "function"
    && typeof navigator.mediaDevices?.enumerateDevices === "function";
  const unnamed = speakers !== null && !speakers.some(s => s.label);
  const missingInput = devices !== null && (prefs.device ? !devices.includes(prefs.device) : !devices.length);
  const output = canChoose ? prefs.output : "";
  const selectedSpeaker = speakers?.find(s => s.deviceId === output);
  const missingOutput = !!output && speakers !== null && !selectedSpeaker;
  const audible = !prefs.muted && prefs.volume > 0;
  const canReplay = audible && (!output || (!!selectedSpeaker && !outputError));

  useLayoutEffect(() => () => {
    request.current++;
    tester.close();
  }, [tester, tab, running, output, missingOutput, audible]);

  async function nameSpeakers() {
    const id = request.current;
    setAsking(true);
    setSpeakerError(null);
    try {
      const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
      for (const track of stream.getTracks()) track.stop();
      if (id === request.current) look();
    } catch (e) {
      if (id === request.current) setSpeakerError(errorText(e));
    } finally {
      setAsking(false);
    }
  }
  const field = "w-full bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-2 py-1.5 text-[12px] disabled:opacity-50";
  const label = "block space-y-1.5 text-[11px] text-[var(--color-muted)]";

  return (
    <TalkSettingsPanel tab={tab} onTabChange={setTab} onClose={onClose}>
      {testProblem && <div className="text-[11px] text-[var(--color-warn)]">
        <p role="alert">{testProblem}</p>
        <p>{t("uxliveio.access")}</p>
      </div>}
      {tab === "mic" && (
        <>
          <div className={label}>
            <span>{t("talk.device")}</span>
            <select value={prefs.device} onChange={(e) => { setTalkPrefs({ device: e.target.value }); relisten(); }} className={field} {...named(t("talk.device"))}>
              <option value="">{t("talk.deviceDefault")}</option>
              {prefs.device && !devices?.includes(prefs.device) && <option value={prefs.device} disabled>{prefs.device}</option>}
              {devices?.map((d) => <option key={d} value={d}>{d}</option>)}
            </select>
            {prefs.device && <span className="block">{prefs.device}</span>}
            {(missingInput || inputError) && <div role="alert" className="text-warn">
              {inputError || t("uxliveio.missing")} {inputError && t("uxliveio.access")}
              <button type="button" className={small} onClick={look}>{t("turnLevel.retry")}</button>
            </div>}
            {running ? <InputLevel enabled /> : devices && !missingInput && !inputError &&
              <MicTest key={JSON.stringify([prefs.device, output, missingOutput, audible])}
                device={prefs.device} output={output} canReplay={canReplay} onProblem={onTestProblem} />}
          </div>
          <label className={label}>{t("liveModel.input")}
            <select className={field} disabled={locked} value={active?.input ?? profile.input ?? "default"}
              onChange={e => void chooseProfile({ input: e.target.value as LiveInput })}>
              <option value="default">{t("listen.engine_default")}</option>
              <option value="half_duplex">{t("liveModel.echo")}</option>
            </select>
          </label>
          {(selectedCleanup || routes.some(r => r.task === "live")) && <>
            <label className={label}>{t("listen.denoise")}
              <select className={field} disabled={locked} value={selectedCleanup ?? "default"}
                onChange={e => void chooseProfile({ cleanup: e.target.value })}>
                <option value="default">{t("listen.engine_default")}</option>
                {selectedCleanup && selectedCleanup !== "default" && !routes.some(r => r.route_id === selectedCleanup) &&
                  <option value={selectedCleanup} disabled>{active?.cleanup?.model} {t("liveModel.unavailable")}</option>}
                {options("live")}
              </select>
            </label>
            {slot("live", selectedCleanup)}
          </>}
          <label className={label}>{t("talk.asr")}
            <select value={selectedAsr ?? prefs.asr} disabled={locked} onChange={e => {
              const value = e.target.value;
              if (routes.some(r => r.route_id === value)) void chooseProfile({ asr: value });
              else void chooseProfile({ asr: undefined }, value);
            }} className={field}>
              {LIVE_ASR.map((e) => <option key={e} value={e} disabled={running && !e}>{t(`listen.engine_${e || "default"}`)}</option>)}
              {selectedAsr && !routes.some(r => r.route_id === selectedAsr) &&
                <option value={selectedAsr} disabled>{active?.asr.model} {t("liveModel.unavailable")}</option>}
              {options("asr")}
            </select>
          </label>
          {slot("asr", selectedAsr)}
          <label className={label}>{t("liveModel.turn")}
            <select className={field} disabled={locked} value={selectedTurn ?? "default"}
              onChange={e => void chooseProfile({ turn: e.target.value })}>
              <option value="default">{t("listen.engine_default")}</option>
              <option value="timer">{t("liveModel.timer")}</option>
              {selectedTurn && !["timer", "default"].includes(selectedTurn) && !routes.some(r => r.route_id === selectedTurn) &&
                <option value={selectedTurn} disabled>{t("liveModel.smart")} {t("liveModel.unavailable")}</option>}
              {options("turn")}
            </select>
          </label>
          {slot("turn", selectedTurn)}
          {active && <p role="status" className="wrap-anywhere text-[12px]">
            {active.cleanup?.model}
            {t("liveModel.active")} {active.input_id === "half_duplex" ? t("liveModel.echo") : t("liveModel.text")} ·
            {" "}{active.asr.engine} · {active.asr.model} · {active.label} · {active.lang} ·
            {" "}{active.turn === "timer" ? t("liveModel.timer") : active.turn_route?.model ?? t("liveModel.smart")}
          </p>}
          {(talk.error || active?.reason) && <p role="alert" className="wrap-anywhere text-[12px] text-[var(--color-warn)]">
            {talk.error ?? t("liveModel.unavailable")} {active?.reason}
          </p>}
          <label className={label}>{t("talk.lang")}
            <select value={supported ? lang : ""} aria-invalid={!supported} disabled={locked} onChange={e => {
              if (!languages.includes(e.target.value)) return;
              setTalkPrefs({ lang: e.target.value });
              relisten();
            }} className={field}>
              {!supported && <option disabled value="">{lang === "auto" ? t("talk.langAuto") : lang}</option>}
              {languages.map(l => <option key={l} value={l}>{l === "auto" ? t("talk.langAuto") : l.toUpperCase()}</option>)}
            </select>
          </label>
          {!supported && <p role="alert" className="text-warn">{t("asrLanguageChoices.unsupported")}</p>}
          {parakeet && !selectedAsr && prefs.lang !== "auto" && <p className="text-[11px] text-[var(--color-muted)]">{t("talk.parakeetLang")}</p>}
        </>
      )}
      {tab === "voice" && <><VoiceTab /><InterruptSetting /></>}
      {tab === "speaker" && (
        <div className={label}>
          <span>{t("talk.output")}</span>
          <select value={output} disabled={!canChoose} onChange={(e) => { setSpeakerError(null); setTalkPrefs({ output: e.target.value }); }} className={field} {...named(t("talk.output"))}>
            <option value="">{t("talk.outputDefault")}</option>
            {output && !selectedSpeaker && <option disabled value={output}>{t("uxliveio.missing")}</option>}
            {canChoose && speakers?.filter((s) => s.deviceId && s.deviceId !== "default").map((s, i) => <option key={s.deviceId} value={s.deviceId}>{s.label || `${t("talk.output")} ${(i + 1).toLocaleString(i18n.language)}`}</option>)}
          </select>
          {output && <span className="block">{selectedSpeaker?.label}</span>}
          {canChoose && (missingOutput || outputError) && <div role="alert" className="text-warn">
            {outputError || t("uxliveio.missing")}
            <button type="button" className={small} onClick={look}>{t("turnLevel.retry")}</button>
          </div>}
          {speakerError && <p role="alert" className="text-warn">{speakerError} {t("uxliveio.access")}</p>}
          {!canChoose && <span className="block">{t("talk.outputUnsupported")}</span>}
          {!running && canChoose && unnamed && (
            <span className="flex flex-wrap items-center justify-between gap-2">
              <span>{t("talk.outputNamesHint")}</span>
              <button type="button" disabled={asking} {...personOnly(true)} onClick={(event) => {
                if (!byPerson(event)) return;
                void nameSpeakers();
              }} className={small}>{t("talk.outputNames")}</button>
            </span>
          )}
          <LevelMeter peak={outPeak} label={t("talk.outputLevel")} />
          <div className="flex items-center gap-2">
            <Tip text={prefs.muted ? t("talk.agentUnmute") : t("talk.agentMute")}>
              <button onClick={() => setTalkPrefs({ muted: !prefs.muted })} aria-pressed={prefs.muted} className={`${round_} ${quiet} w-8 h-8 shrink-0`} {...named(prefs.muted ? t("talk.agentUnmute") : t("talk.agentMute"))}>
                {prefs.muted ? <VolumeX size={14} /> : <Volume2 size={14} />}
              </button>
            </Tip>
            <input type="range" min={0} max={1} step={0.05} value={prefs.volume} disabled={prefs.muted} onChange={(e) => setTalkPrefs({ volume: Number(e.target.value) })} className="flex-1 accent-[var(--color-accent)]" {...named(t("talk.volume"))} />
            <span className="mono shrink-0 text-right text-[11px]">{prefs.volume.toLocaleString(i18n.language, { style: "percent" })}</span>
          </div>
          {!running && <button type="button" disabled={!canReplay} onClick={() => {
            const id = ++request.current;
            setSpeakerError(null);
            tester.close();
            tester.chime(output, prefs.volume).catch((e: unknown) => {
              if (id !== request.current) return;
              tester.close();
              setSpeakerError(errorText(e));
            });
          }} className={small}>{t("talk.testSpeaker")}</button>}
        </div>
      )}
      {problem && <p role="alert" className="text-[11px] text-[var(--color-warn)]">{problem}</p>}
    </TalkSettingsPanel>
  );
}

/** The conversation's controls, as voice modes have them: start or end, mute the microphone (M), the microphone and
 * sound, stop the agent, and a field to write to the agent instead of saying it. */
export default function TalkControls({ talk, compact = false, children }: { talk: Talk; compact?: boolean; children?: ReactNode }) {
  const { t } = useTranslation();
  const [menu, setMenu] = useState(false);
  const [testProblem, setTestProblem] = useState<string | null>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const [draft, setDraft] = useState("");
  const { running, muted, speaking } = talk;

  useEffect(() => {
    if (menu) return;
    const key = (e: KeyboardEvent) => {
      const typing = e.target instanceof HTMLElement && (e.target.closest("input, textarea, select, [contenteditable]") !== null);
      if (!typing && running && !e.ctrlKey && !e.metaKey && !e.altKey && e.code === "KeyM") {
        e.preventDefault();
        if (muted && !byPerson(e)) return;
        void talk.toggleMute();
      }
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, [menu, running, muted, talk]);

  const send = async () => {
    const text = draft.trim();
    if (!text) return;
    if (await talk.type(text)) setDraft("");
  };

  const size = compact ? "w-9 h-9" : "w-11 h-11";
  const main = compact ? "w-11 h-11" : "w-14 h-14";
  return (
    <div className={`shrink-0 flex flex-col items-center gap-3 ${compact ? "" : "w-full max-w-xl min-w-0 @container"}`}>
      {!compact && (
        <form onSubmit={(e) => { e.preventDefault(); void send(); }} className="flex w-full items-center gap-2 rounded-full border border-[var(--color-border)] bg-[var(--color-surface)] pl-4 pr-1 py-1 focus-within:border-[var(--color-accent)]">
          <input value={draft} onChange={(e) => setDraft(e.target.value)} disabled={!running} placeholder={t("talk.typePlaceholder")} className="flex-1 min-w-0 bg-transparent text-[13px] outline-none disabled:opacity-50" {...named(t("talk.typePlaceholder"))} />
          <button type="submit" disabled={!running || !draft.trim()} className={`${round_} w-8 h-8 bg-[var(--color-accent)] text-[var(--color-on-accent)]`} {...named(t("talk.send"))}>
            <SendHorizontal size={14} />
          </button>
        </form>
      )}
      {!menu && testProblem && !compact && <p role="alert" className="max-w-full wrap-anywhere text-[11px] text-[var(--color-warn)]">{testProblem}</p>}
      <div className={`flex items-center justify-center gap-2 ${compact ? "" : "w-full flex-wrap"}`}>
        <div className={`flex items-center justify-center ${compact ? "gap-2" : "max-w-full flex-wrap gap-1 @xs:gap-2"}`}>
          <Tip text={t("talk.settings")}>
            <button ref={trigger} onClick={() => setMenu(!menu)} aria-haspopup="dialog" aria-expanded={menu} className={`${round_} ${quiet} ${size}`} {...named(t("talk.settings"))}>
              <ChevronUp size={16} className={`transition-transform ${menu ? "" : "rotate-180"}`} />
            </button>
          </Tip>
          {menu && <TalkSettings talk={talk} running={running} relisten={() => { if (running) void talk.relisten(); }}
            testProblem={testProblem} onTestProblem={setTestProblem}
            onClose={() => { setTestProblem(null); setMenu(false); trigger.current?.focus(); }} />}
          {running && (
            <Tip text={t("talk.muteHint")}>
              <button onClick={(e) => { if (muted && !byPerson(e)) return; void talk.toggleMute(); }} aria-pressed={muted} className={`${round_} ${size} ${muted ? "bg-[var(--color-warn)] text-[var(--color-on-warn)]" : quiet}`} {...personOnly(muted)} {...named(muted ? t("talk.unmute") : t("talk.mute"))}>
                {muted ? <Play size={16} /> : <Pause size={16} />}
              </button>
            </Tip>
          )}
          <Tip text={running ? t("talk.micOffHint") : t("talk.micOnHint")}>
            <button onClick={(e) => { if (!running && !byPerson(e)) return; void talk.toggleMic(); }} {...personOnly(!running)} className={`${round_} ${main} ${running ? "bg-[var(--color-bad)] text-[var(--color-on-bad)]" : "bg-[var(--color-accent)] text-[var(--color-on-accent)]"}`} {...named(running ? t("talk.micOff") : t("talk.micOn"))}>
              {running ? <X size={compact ? 18 : 22} /> : <AudioLines size={compact ? 18 : 22} />}
            </button>
          </Tip>
          <Tip text={t("talk.silenceHint")}>
            <button onClick={talk.silence} disabled={!speaking} className={`${round_} ${quiet} ${size}`} {...named(t("talk.silence"))}>
              <Square size={14} />
            </button>
          </Tip>
        </div>
        {children && (compact ? children : <div className="flex max-w-full flex-wrap items-center justify-center gap-2">{children}</div>)}
      </div>
    </div>
  );
}
