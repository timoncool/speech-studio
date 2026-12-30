import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Mic, X } from "lucide-react";
import { api, getCodedPolled, postCoded, sendCoded } from "../../lib/api";
import { named } from "../../lib/a11y";
import { errorText } from "../../lib/voices";
import { Tip } from "../Hint";

type MicState = { on: false } | { on: true; what: "live" | "listening" | "voice" | "test"; seconds: number; muted: boolean; asr?: string | null; session_id?: string };

const OFF = {
  live: () => sendCoded("DELETE", "/speech/listen"),
  listening: () => postCoded("/listen/record/stop", {}),
  test: () => postCoded("/record/test/stop", {}),
};

const clock = (s: number) => `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;

/** While the microphone records - Live, a Listening recording, a voice, a microphone test - the top bar says so, for
 * how long, and turns it off from any screen. */
export default function MicIndicator() {
  const [mic, setMic] = useState<MicState>({ on: false });
  const [problem, setProblem] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    let issued = 0;
    let applied = 0;
    const read = async () => {
      const ticket = ++issued;
      try {
        const state = await getCodedPolled<MicState>("/mic/state");
        if (!alive || ticket <= applied) return;
        applied = ticket;
        setProblem(null);
        setMic(state);
      } catch (e) {
        if (!alive || ticket <= applied) return;
        applied = ticket;
        setProblem(errorText(e));
      }
    };
    void read();
    const id = window.setInterval(() => void read(), 1000);
    return () => { alive = false; window.clearInterval(id); };
  }, []);

  if (!mic.on) return null;
  return <ActiveMic key={mic.what === "voice" ? `voice:${mic.session_id}` : mic.what} mic={mic} pollError={problem} />;
}

function ActiveMic({ mic, pollError }: { mic: Extract<MicState, { on: true }>; pollError: string | null }) {
  const { t } = useTranslation();
  const pending = useRef(false);
  const [problem, setProblem] = useState<string | null>(null);
  const [stopping, setStopping] = useState(false);
  const id = mic.session_id;
  const action = mic.what !== "voice" ? OFF[mic.what]
    : typeof id === "string" && id.trim() ? () => api.recordStop({ session_id: id, transcribe: true }) : null;
  const stop = async () => {
    if (pending.current || !action) return;
    pending.current = true;
    setStopping(true);
    setProblem(null);
    try {
      await action();
      if (mic.what !== "voice") {
        pending.current = false;
        setStopping(false);
      }
    } catch (e) {
      pending.current = false;
      setStopping(false);
      setProblem(errorText(e));
    }
  };
  const text = mic.muted ? t("mic.paused") : t("mic.on");
  return (
    <span role="status" className={`inline-flex shrink-0 items-center gap-1.5 rounded-full border pl-2 pr-1 py-0.5 text-[12px] font-medium ${mic.muted ? "border-[var(--color-warn)] text-[var(--color-warn)]" : "border-[var(--color-bad)] text-[var(--color-bad)]"}`}>
      <Mic size={12} className={mic.muted ? "" : "animate-pulse"} aria-hidden />
      <span>{text}</span>
      <span className="text-[var(--color-muted)]" title={mic.asr ?? undefined}>{t(`mic.what_${mic.what}`)}{mic.asr ? ` · ${mic.asr}` : ""} {clock(mic.seconds)}</span>
      <Tip text={problem ?? pollError ?? (action ? t("mic.offHint") : t("mic.voiceUnavailable"))}>
        <button onClick={stop} disabled={!action || stopping} className="grid h-5 w-5 place-items-center rounded-full hover:bg-[var(--color-surface-2)] disabled:opacity-40" {...named(t("mic.off"))}>
          <X size={12} />
        </button>
      </Tip>
    </span>
  );
}
