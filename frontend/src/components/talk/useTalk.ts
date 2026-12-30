import { useCallback, useContext, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, type McpStatus } from "../../lib/api";
import { aloudPlayback, onLiveEvents } from "../../lib/livePlayback";
import { receiveTalkFeed } from "../../lib/talkFeed";
import { AMPHION, AmphionSupport, HARU, onTalkPrefs, pendingProfile, proposeProfile, readyForDuplex, setTalkPrefs, talkPrefs } from "../../lib/talkPrefs";
import { followDuplexDeparture } from "../../lib/nativeDuplex";
import { talkApi, type HeardLine, type Played, type NativeSession } from "../../lib/talk";
import { haruSupport, subscribeDuplex } from "../../lib/duplexPlayback";
import { useAfterDownload } from "../../lib/useAfterDownload";
import { errorText } from "../../lib/voices";
import { applyLive, type ActiveLive, type LiveProfile } from "../../lib/liveModel";
import type { TalkState } from "./visual";

export type Turn = { who: "person" | "agent"; text: string; at: number };
type AgentStart = { project: string; index: number; at: number; loading: boolean };

const phraseKey = (project: string, block: string) => JSON.stringify([project, block]);

/** A spoken conversation with an agent through the studio: what the person says heard live, what the agent says as it
 * starts each phrase, and the state of both. `fed`: the sound plays in another window, which sends its loudness. */
/** Whether another change came while the microphone was restarting (read through a call: the restart awaits). */
const changedAgain = (s: { current: string }) => s.current === "again";

export function useTalk({ fed }: { fed: boolean }) {
  const [running, setRunning] = useState(false);
  const { t } = useTranslation();
  const support = useContext(AmphionSupport);
  const starting = useRef<number | null>(null);
  const pendingNative = useRef<(() => void) | null>(null);
  const duplex = useRef(false);
  const native = useRef<{ session: NativeSession; close?: () => void } | null>(null);
  const conversation = useRef<((kind: "reset" | "start" | "text" | "end", text?: string) => void) | null>(null);
  const nativeTimeline = useRef(false);
  const [profile, setProfile] = useState<LiveProfile>({});
  const [active, setActive] = useState<ActiveLive | null>(null);
  const [applying, setApplying] = useState(false);
  const revision = useRef(0);
  const changing = useRef<number | null>(null);
  const stopping = useRef(false);
  const [muted, setMuted] = useState(false);
  const [heard, setHeard] = useState<HeardLine[]>([]);
  const [partial, setPartial] = useState("");
  const [saying, setSaying] = useState<string | null>(null);
  const [voiceLoading, setVoiceLoading] = useState(false);
  const [turns, setTurns] = useState<Turn[]>([]);
  const [evidence, setEvidence] = useState<(Played | undefined)[]>([]);
  const [agent, setAgent] = useState<McpStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [phraseError, setPhraseError] = useState<string | null>(null);
  const [speaking, setSpeaking] = useState(false);
  const micLevel = useRef(0);
  const fedLevel = useRef(0);
  const fedBands = useRef<number[]>([]);

  const revoke = useCallback(() => {
    const owner = native.current;
    if (!owner && !pendingNative.current) return;
    const request = ++revision.current;
    pendingNative.current = null;
    starting.current = null;
    native.current = null;
    duplex.current = false;
    owner?.close?.();
    conversation.current?.("end");
    setRunning(false);
    setMuted(false);
    if (owner) return talkApi.listenStop(owner.session).catch(error => {
      if (revision.current === request) setError(errorText(error));
      else console.error("[ERROR] duplex stop:", error);
    });
  }, []);

  useEffect(() => {
    let disposed = false;
    const unfollow = onTalkPrefs(() => pendingNative.current?.());
    const offDeparture = followDuplexDeparture(revoke);
    let seen = -1;
    let polling = false;
    const texts = new Map<string, string>();
    const starts = new Map<string, AgentStart>();
    const confirmed = new Map<string, Played>();
    let current: AgentStart | null = null;
    // Reserve an agent's place at start, even if the person speaks again before its text arrives.
    const timeline: (Turn | null)[] = [];
    const publish = () => {
      setTurns(timeline.filter((turn) => turn !== null));
      setEvidence(timeline.flatMap((turn, index) => {
        if (!turn) return [];
        const entry = [...starts].find(([, start]) => start.index === index);
        return [entry ? confirmed.get(entry[0]) : undefined];
      }));
    };
    let reply: { index: number; at: number } | null = null;
    conversation.current = (kind, text) => {
      if (kind === "reset") {
        timeline.length = 0;
        texts.clear();
        starts.clear();
        confirmed.clear();
        current = null;
        seen = -1;
        setHeard([]);
        setPartial("");
        setPhraseError(null);
        publish();
      }
      if (kind === "text") {
        if (!reply || !text) return;
        const combined = (timeline[reply.index]?.text ?? "") + text;
        timeline[reply.index] = { who: "agent", text: combined, at: reply.at };
        setSaying(combined);
        if (timeline.length > 256) {
          timeline.shift();
          reply.index--;
        }
        publish();
        return;
      }
      reply = kind === "start" ? { index: timeline.length, at: Date.now() } : null;
      setSaying(null);
    };
    const playback = (event: Event) => {
      if (native.current) return;
      const detail = (event as CustomEvent<{ project: string; block: string; attempt: number; played?: Played }>).detail;
      const key = phraseKey(detail.project, detail.block);
      if (detail.played && detail.played.attempt === detail.attempt) confirmed.set(key, detail.played);
      else confirmed.delete(key);
      publish();
    };
    const playbackError = (event: Event) => setError(errorText((event as CustomEvent<unknown>).detail));
    window.addEventListener("speech:aloud-error", playbackError);
    window.addEventListener("speech:played", playback);

    const id = window.setInterval(() => {
      if (polling || stopping.current || starting.current || native.current) return;
      polling = true;
      const request = revision.current;
      talkApi.heard().then((h: Awaited<ReturnType<typeof talkApi.heard>> & { live_profile?: ActiveLive }) => {
        if (disposed || request !== revision.current) return;
        if (!h.running && changing.current !== null) {
          revision.current++;
          changing.current = null;
          setApplying(false);
        }
        setActive(h.running && h.live_profile ? h.live_profile : null);
        setRunning(h.running);
        setMuted(h.muted);
        setHeard(h.lines);
        setPartial(h.running ? h.partial?.text ?? "" : "");
        if (h.error) setError(h.error);
        else if (h.turn_error) setError(h.turn_error);
        if (seen >= 0 && h.lines.length > seen) {
          for (const line of h.lines.slice(seen)) timeline.push({ who: "person", text: line.text, at: Date.now() });
          publish();
        }
        seen = h.lines.length;
      }, (e: unknown) => { if (!disposed && request === revision.current) setError(errorText(e)); })
        .finally(() => { polling = false; });
    }, 250);

    const unsubscribe = onLiveEvents((ev) => {
      if (disposed) return;
      if (ev.kind === "voice") { setVoiceLoading(ev.loading !== null); return; }
      if (ev.kind === "asr") { setTalkPrefs({ asr: ev.engine }); return; }
      if (ev.kind === "chosen") return;
      if (ev.kind === "lagged" || ev.kind === "hello" || !ev.aloud) return;
      if (ev.kind === "stop") {
        if (current?.project === ev.project) {
          current = null;
          setSaying(null);
        }
        return;
      }
      if (ev.kind !== "start" || duplex.current) return;
      const key = phraseKey(ev.project, ev.block);
      const previous = starts.get(key);
      if (previous && (previous.loading || timeline[previous.index])) return;
      const start = previous ?? { project: ev.project, index: timeline.length, at: Date.now(), loading: false };
      if (!previous) {
        starts.set(key, start);
        timeline.push(null);
      }
      if (!previous || !current) current = start;
      if (current === start) {
        setSaying(null);
        setPhraseError(null);
      }
      const show = (text: string) => {
        timeline[start.index] = { who: "agent", text, at: start.at };
        publish();
        if (current === start) setSaying(text);
      };
      const known = texts.get(key);
      if (known) { show(known); return; }
      start.loading = true;
      talkApi.session(ev.project).then((s) => {
        if (disposed || starts.get(key) !== start) return;
        start.loading = false;
        for (const p of s.phrases) {
          const phrase = phraseKey(ev.project, p.id);
          texts.set(phrase, p.text);
          if (p.played && !confirmed.has(phrase)) confirmed.set(phrase, p.played);
        }
        const text = texts.get(key);
        if (text) show(text);
      }, (e: unknown) => {
        if (disposed) return;
        start.loading = false;
        if (current === start) setPhraseError(errorText(e));
      });
    });
    return () => {
      disposed = true;
      conversation.current = null;
      revision.current++;
      unfollow();
      offDeparture();
      revoke();
      window.removeEventListener("speech:aloud-error", playbackError);
      window.removeEventListener("speech:played", playback);
      unsubscribe();
      window.clearInterval(id);
    };
  }, [revoke]);

  useEffect(() => {
    if (!running) { micLevel.current = 0; return; }
    let disposed = false;
    const id = window.setInterval(() => { talkApi.level().then((l) => { if (!disposed) micLevel.current = l.level; }, () => undefined); }, 80);
    return () => { disposed = true; window.clearInterval(id); };
  }, [running]);

  useEffect(() => {
    if (fed) return receiveTalkFeed((talking, level, bands) => { fedLevel.current = level; fedBands.current = bands; setSpeaking(talking); });
    const id = window.setInterval(() => setSpeaking(aloudPlayback()?.speaking ?? false), 100);
    return () => window.clearInterval(id);
  }, [fed]);

  useEffect(() => {
    let disposed = false;
    const look = () => {
      api.mcpStatus().then((status) => { if (!disposed) setAgent(status); }, () => { if (!disposed) setAgent(null); });
    };
    look();
    const id = window.setInterval(look, 3000);
    return () => { disposed = true; window.clearInterval(id); };
  }, []);

  const { waiting: fetching, caught } = useAfterDownload(setError);
  const again = useRef<() => void>(() => undefined);
  const chooseProfile = useCallback(async (change: LiveProfile, engine?: string) => {
    setError(null);
    if (running) {
      if (!active || changing.current !== null || stopping.current) return;
      const request = ++revision.current;
      changing.current = request;
      setApplying(true);
      try {
        const result = await applyLive(change, { generation: active.generation, engine });
        if (request !== revision.current) return;
        revision.current++;
        setActive(current => current && current.generation > result.live_profile.generation ? current : result.live_profile);
      } catch (e) {
        if (request === revision.current) setError(errorText(e));
        return;
      } finally {
        if (changing.current === request) {
          changing.current = null;
          setApplying(false);
        }
      }
    }
    if (engine !== undefined) setTalkPrefs({ asr: engine });
    setProfile(previous => {
      const settings = { ...previous.settings };
      if ("cleanup" in change) delete settings.live;
      if ("asr" in change) delete settings.asr;
      if ("turn" in change) delete settings.turn;
      Object.assign(settings, change.settings);
      return { ...previous, ...change, settings: Object.keys(settings).length ? settings : undefined };
    });
  }, [running, active]);
  const listen = useCallback(async () => {
    if (stopping.current || starting.current || native.current) return;
    const { lang, device, asr, profile: saved } = talkPrefs();
    const candidate = pendingProfile();
    const selected = candidate ? candidate.profile : saved;
    if (selected && selected !== HARU && (selected !== AMPHION || !readyForDuplex(support))) {
      setError(t("amphion.blocked"));
      return;
    }
    const request = ++revision.current;
    starting.current = request;
    if (selected) pendingNative.current = () => {
      if (pendingProfile() !== candidate || talkPrefs().profile !== saved) revoke();
    };
    try {
      if (selected === HARU) {
        const status = await haruSupport();
        if (request !== revision.current || candidate !== pendingProfile()) return;
        if (!status.binding || (candidate && candidate.identity !== status.identity) || !aloudPlayback())
          throw new Error(t(status.problem ?? "haru.contract"));
      }
      const r = selected ? await talkApi.listenStart(lang, device || undefined, undefined, selected)
        : profile.input || profile.cleanup || profile.turn || profile.asr
        ? await applyLive(profile, { lang, device: device || undefined, engine: profile.asr ? undefined : asr || undefined })
        : await talkApi.listenStart(lang, device || undefined, asr || undefined);
      if (revision.current !== request) {
        if (selected && "session_id" in r) await talkApi.listenStop(r);
        return;
      }
      const confirmProfile = () => {
        if (revision.current !== request) return;
        if (candidate !== pendingProfile()) {
          if (selected) revoke();
          return;
        }
        pendingNative.current = null;
        if (candidate) {
          setTalkPrefs({ profile: selected });
          proposeProfile(null);
        }
      };
      if (selected) {
        if (!("session_id" in r)) throw new Error(t("haru.contract"));
        const session = r;
        if (session.profile !== selected || candidate !== pendingProfile() || !aloudPlayback()) {
          await talkApi.listenStop(session);
          throw new Error(t("haru.contract"));
        }
        native.current = { session };
        const close = subscribeDuplex(session, confirmProfile, error => {
          if (revision.current !== request) return;
          if (error) {
            revoke();
            setError(selected === HARU ? `${errorText(error)} ${t("haru.return")}` : errorText(error));
          } else {
            revision.current++;
            pendingNative.current = null;
            native.current = null;
            duplex.current = false;
            conversation.current?.("end");
            setRunning(false);
          }
          if (candidate === pendingProfile()) proposeProfile(null);
        }, (kind, text) => {
          if (revision.current === request && native.current?.session === session) conversation.current?.(kind, text);
        });
        conversation.current?.("reset");
        nativeTimeline.current = true;
        native.current = { session, close };
      } else {
        if (nativeTimeline.current) {
          conversation.current?.("reset");
          nativeTimeline.current = false;
        }
        confirmProfile();
        revision.current++;
      }
      if ("turn" in r && r.turn?.note) setError(r.turn.note);
      duplex.current = !!selected;
      setRunning(true);
      setMuted("muted" in r && r.muted === true);
    } catch (e) {
      if (request !== revision.current) {
        console.warn("Late Live start:", e);
        return;
      }
      pendingNative.current = null;
      if (selected && native.current) {
        const { session } = native.current;
        native.current = null;
        void talkApi.listenStop(session).catch(error => console.error("[ERROR] duplex stop:", error));
      }
      if (request === revision.current && candidate === pendingProfile()) proposeProfile(null);
      if (request === revision.current && selected === HARU) setError(`${errorText(e)} ${t("haru.return")}`);
      else if (request === revision.current && (selected || !caught(e, () => {
        if (request === revision.current && !talkPrefs().profile) again.current();
      }))) setError(errorText(e));
    } finally {
      if (starting.current === request) starting.current = null;
    }
  }, [caught, profile, support, t, revoke]);
  useEffect(() => {
    again.current = () => { void listen(); };
  }, [listen]);

  const currentToggle = useRef<(() => Promise<void>) | null>(null);
  const toggleMic = useCallback(async function toggle(): Promise<void> {
    if (currentToggle.current !== toggle) return;
    setError(null);
    if (pendingNative.current && !native.current) {
      revoke();
      return;
    }
    if (!running) return listen();
    if (stopping.current) return;
    if (native.current) { await revoke(); return; }
    stopping.current = true;
    revision.current++;
    changing.current = null;
    setApplying(false);
    try {
      // ending the conversation ends what the agent is saying too, as hanging up a call does
      await Promise.all([talkApi.silence(), talkApi.listenStop()]);
      revision.current++;
      setActive(null);
      setRunning(false);
      setPartial("");
    } catch (e) {
      setError(errorText(e));
    } finally {
      stopping.current = false;
    }
  }, [running, listen, revoke]);
  useEffect(() => {
    currentToggle.current = toggleMic;
    return () => { currentToggle.current = null; };
  }, [toggleMic]);

  // a recogniser, language or microphone chosen while listening applies at once: the microphone starts again with it
  const switching = useRef<"idle" | "busy" | "again">("idle");
  const relisten = useCallback(async () => {
    if (!running || stopping.current || duplex.current || pendingProfile() || talkPrefs().profile) return;
    // changes made while the microphone restarts end in one restart with the last of them
    if (switching.current !== "idle") {
      switching.current = "again";
      return;
    }
    switching.current = "busy";
    try {
      do {
        switching.current = "busy";
        setError(null);
        const request = ++revision.current;
        await talkApi.listenStop();
        if (revision.current !== request) return;
        await listen();
      } while (changedAgain(switching));
    } catch (e) {
      setError(errorText(e));
    } finally {
      switching.current = "idle";
    }
  }, [running, listen]);

  const toggleMute = useCallback(async () => {
    if (starting.current || stopping.current) return;
    const request = revision.current;
    setError(null);
    try {
      const paused = (await talkApi.toggleMute(native.current?.session)).muted;
      if (request !== revision.current) return;
      setMuted(paused);
      // a pause stops the agent's speech too: what it says next waits for the person's next phrase
      if (paused && !duplex.current) await talkApi.silence();
    } catch (e) {
      if (request === revision.current) setError(errorText(e));
    }
  }, []);

  const type = useCallback(async (text: string) => {
    if (duplex.current) return false;
    setError(null);
    try {
      await talkApi.type(text);
      return true;
    } catch (e) {
      setError(errorText(e));
      return false;
    }
  }, []);

  const silence = useCallback(() => { talkApi.silence().catch((e: unknown) => setError(errorText(e))); }, []);

  const lastPerson = turns.filter((x) => x.who === "person").at(-1);
  const lastAgent = turns.filter((x) => x.who === "agent").at(-1);
  const state: TalkState = speaking ? "speaking"
    : running && muted ? "muted"
    : partial ? "hearing"
    : running && lastPerson && (!lastAgent || lastAgent.at < lastPerson.at) && agent?.agent_connected ? "thinking"
    : running ? "listening" : "off";
  const loudness = useCallback(
    () => (speaking ? (fed ? fedLevel.current : aloudPlayback()?.level() ?? 0) : micLevel.current),
    [speaking, fed],
  );

  // the agent's voice is heard in bands; the person's microphone is heard by the studio, which tells only its loudness,
  // so their bands are that loudness shaped like a voice: strongest low, a drift so they do not move as one
  const bands = useCallback((n: number): number[] => {
    if (speaking) {
      if (!fed) return aloudPlayback()?.bands(n) ?? new Array<number>(n).fill(0);
      const src = fedBands.current;
      if (!src.length) return new Array<number>(n).fill(fedLevel.current);
      return Array.from({ length: n }, (_, i) => src[Math.min(src.length - 1, Math.floor((i * src.length) / n))]);
    }
    const level = micLevel.current;
    const now = performance.now() / 1000;
    return Array.from({ length: n }, (_, i) => {
      const shape = 1 - 0.6 * (i / Math.max(1, n - 1));
      const drift = 0.75 + 0.25 * Math.sin(now * 7 + i * 1.7);
      return Math.min(1, level * 1.6 * shape * drift);
    });
  }, [speaking, fed]);

  return { state, running, muted, bands, toggleMute, type, heard, partial, saying, turns, evidence, lastPerson, lastAgent, agent, error: error ?? phraseError, fetching, voiceLoading, speaking, loudness, toggleMic, relisten, silence,
    profile, active, applying, chooseProfile };
}
