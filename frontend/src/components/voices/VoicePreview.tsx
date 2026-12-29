import { useLayoutEffect, useRef, useState, type Ref } from "react";
import { useTranslation } from "react-i18next";
import { Play, Square } from "lucide-react";
import type { VoiceEntry } from "../../lib/api";
import { playPreview, sampleUrl } from "../../lib/voicePreview";
import { voiceLabel } from "../../lib/voices";

export default function VoicePreview({ voice, shortcut, buttonRef, onFailure }: {
  voice: VoiceEntry;
  shortcut?: string;
  buttonRef?: Ref<HTMLButtonElement>;
  onFailure?: () => void;
}) {
  const { t } = useTranslation();
  const url = sampleUrl(voice);
  const revision = voice.audio_revision ?? voice.revision;
  const stop = useRef<(() => void) | null>(null);
  const [playing, setPlaying] = useState(false);
  const [failed, setFailed] = useState<string>();
  useLayoutEffect(() => () => stop.current?.(), [url, revision]);
  const action = playing ? t("voices.stop") : t("voice.preview");
  const label = action + ": " + voiceLabel(voice);
  function toggle() {
    if (stop.current) return stop.current();
    setFailed(undefined);
    setPlaying(true);
    stop.current = playPreview(url, (error) => {
      stop.current = null;
      setPlaying(false);
      if (error) {
        setFailed(url);
        onFailure?.();
      }
    });
  }
  return (
    <span className="min-w-0 text-xs">
      <button ref={buttonRef} type="button" tabIndex={shortcut ? -1 : undefined} aria-label={label} title={label} aria-keyshortcuts={shortcut}
        aria-pressed={playing} onClick={(e) => { e.preventDefault(); e.stopPropagation(); toggle(); }}
        className={`inline-flex items-center gap-1 max-w-full p-1.5 rounded-md ${playing ? "bg-[var(--color-accent)] text-[var(--color-on-accent)]" : "bg-[var(--color-surface-2)] hover:text-[var(--color-accent)]"}`}>
        {playing ? <Square size={13} /> : <Play size={13} />}
        {shortcut && buttonRef && <kbd>{shortcut}</kbd>}
      </button>
      {failed === url && <span role="alert" className="block text-[var(--color-warn)]">{t("audition.unavailable")}</span>}
    </span>
  );
}
