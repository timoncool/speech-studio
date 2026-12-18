import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Play, Square, TriangleAlert } from "lucide-react";
import { api, type VoiceEntry } from "../../lib/api";
import { voiceLabel } from "../../lib/voices";

import { playPreview } from "../../lib/voicePreview";

export default function VoicePreview({ voice, label }: { voice: VoiceEntry; label?: string }) {
  const url = api.voiceSampleUrl(voice.name, false, voice.audio_revision ?? voice.size);
  return <PreviewButton key={url} url={url} name={voiceLabel(voice)} label={label} />;
}

function PreviewButton({ url, name, label }: { url: string; name: string; label?: string }) {
  const { t } = useTranslation();
  const cancel = useRef<(() => void) | null>(null);
  const [playing, setPlaying] = useState(false);
  const [failed, setFailed] = useState(false);
  useEffect(() => () => cancel.current?.(), []);
  const toggle = () => {
    if (cancel.current) { cancel.current(); return; }
    setPlaying(true);
    setFailed(false);
    cancel.current = playPreview(url, error => {
      cancel.current = null;
      setPlaying(false);
      setFailed(error);
    });
  };
  const title = [failed ? t("voices.sampleFailed") : playing ? t("voices.stop") : t("voice.preview"), label, name].filter(Boolean).join(" · ");
  return <button type="button" title={title} aria-label={title} aria-pressed={playing}
    className="shrink-0 p-1.5 rounded-md bg-[var(--color-surface-2)] text-[var(--color-text)] hover:text-[var(--color-accent)]"
    onClick={event => { event.stopPropagation(); toggle(); }}>
    {failed ? <TriangleAlert size={14} /> : playing ? <Square size={14} /> : <Play size={14} />}
  </button>;
}
