import { useTranslation } from "react-i18next";
import { Mic, MicOff, PhoneOff, Square, X } from "lucide-react";
import { byPerson, personOnly } from "../../lib/person";
import { named } from "../../lib/a11y";
import { useTalkPrefs } from "../../lib/talkPrefs";
import { Tip } from "../Hint";
import TalkVisual from "./TalkVisual";
import { useTalk } from "./useTalk";
import { TALK_STYLES, type TalkStyle } from "./visual";

/** The desktop shell closes the widget's window when it goes here; a browser's popup closes itself on it. */
const CLOSE = "/?widget&close";

/** Live as a bar over every other window: the picture, what is being said, and the microphone. The sound plays in the
 * main window, which sends the bar its loudness. */
export default function TalkWidget() {
  const { t } = useTranslation();
  const prefs = useTalkPrefs();
  const look: TalkStyle = TALK_STYLES.includes(prefs.style as TalkStyle) ? (prefs.style as TalkStyle) : "aura";
  const talk = useTalk({ fed: true });
  const { state, running, muted, partial, saying, lastAgent, speaking, loudness, error } = talk;
  const line = error ?? saying ?? (state === "hearing" ? partial : lastAgent?.text ?? "");
  const status = error ? t("uxliveflow.error") :
    state === "off" || state === "muted" ? t(`uxliveflow.${state}`) : t(`talk.state_${state}`);
  const button = "grid h-8 w-8 shrink-0 place-items-center rounded-full transition-colors disabled:opacity-40";

  return (
    <main data-tauri-drag-region title={t("talk.widgetMove")} className="flex h-full w-full items-center p-6 select-none">
      <div data-tauri-drag-region className="flex h-full w-full items-center gap-2 rounded-full border border-[var(--color-border)] bg-[var(--color-overlay)]/95 pl-1.5 pr-2 text-[var(--color-text)] shadow-lg backdrop-blur-xl">
        <TalkVisual compact look={look} state={state} level={loudness} bands={talk.bands} token={state === "thinking" ? "--color-accent-2" : "--color-accent"} className={look === "wave" || look === "bars" || look === "matrix" ? "pointer-events-none h-10 w-16 shrink-0" : "pointer-events-none h-11 w-11 shrink-0"} />
        <div data-tauri-drag-region className="min-w-0 flex-1 leading-tight">
          <div role={error ? "alert" : "status"}>
            <p title={status} className="truncate text-[11px] font-medium text-[var(--color-text)]/85">{status}</p>
            {error && <p className="truncate text-[13px]" title={error}>{error}</p>}
          </div>
          {!error && <p className="truncate text-[13px]" title={line}>{line}</p>}
        </div>
        {running && (
          <Tip text={t("talk.muteHint")}>
            <button onClick={(e) => { if (muted && !byPerson(e)) return; void talk.toggleMute(); }} aria-pressed={muted} className={`${button} ${muted ? "bg-[var(--color-warn)] text-[var(--color-on-warn)]" : "bg-[var(--color-text)]/10 hover:bg-[var(--color-text)]/20"}`} {...personOnly(muted)} {...named(muted ? t("talk.unmute") : t("talk.mute"))}>
              {muted ? <MicOff size={15} /> : <Mic size={15} />}
            </button>
          </Tip>
        )}
        <Tip text={running ? t("talk.micOffHint") : t("talk.micOnHint")}>
          <button onClick={(e) => { if (!running && !byPerson(e)) return; void talk.toggleMic(); }} {...personOnly(!running)} className={`${button} ${running ? "bg-[var(--color-bad)] text-[var(--color-on-bad)]" : "bg-[var(--color-accent)] text-[var(--color-on-accent)]"}`} {...named(running ? t("talk.micOff") : t("talk.micOn"))}>
            {running ? <PhoneOff size={15} /> : <Mic size={15} />}
          </button>
        </Tip>
        <Tip text={t("talk.silenceHint")}>
          <button onClick={talk.silence} disabled={!speaking} className={`${button} bg-[var(--color-text)]/10 hover:bg-[var(--color-text)]/20`} {...named(t("talk.silence"))}>
            <Square size={13} />
          </button>
        </Tip>
        <Tip text={t("talk.close")}>
          <button onClick={() => window.location.assign(CLOSE)} className={`${button} hover:bg-[var(--color-text)]/15`} {...named(t("talk.close"))}>
            <X size={15} />
          </button>
        </Tip>
      </div>
    </main>
  );
}
