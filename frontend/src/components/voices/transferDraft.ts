import type { VoiceEntry } from "../../lib/api";

export type TransferDraft = {
  lang: string;
  texts: Record<string, string>;
  name: string;
};

const sessions = new Map<string, { value: TransferDraft; until: number }>();
const MAX_SESSIONS = 8;
const HOUR = 60 * 60 * 1000;

export function transferKey(voice: VoiceEntry) {
  return JSON.stringify([voice.name, voice.audio_revision, voice.size, voice.card.lang, voice.transcript]);
}

function expire() {
  const now = Date.now();
  for (const [key, entry] of sessions) if (entry.until <= now) sessions.delete(key);
}

export function readTransferDraft(key: string): TransferDraft | undefined {
  expire();
  return sessions.get(key)?.value;
}

export function writeTransferDraft(key: string, value: TransferDraft) {
  expire();
  sessions.delete(key);
  sessions.set(key, { value, until: Date.now() + HOUR });
  const oldest = sessions.keys().next();
  if (sessions.size > MAX_SESSIONS && !oldest.done) sessions.delete(oldest.value);
}

export function dropTransferDraft(key: string) {
  sessions.delete(key);
}
