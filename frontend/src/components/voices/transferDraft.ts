import type samples from "../../data/voiceTransferSamples.json";
import type { TransferChoice, TransferReference } from "../../lib/api";

export type DraftMode = Pick<TransferChoice, "engine" | "mode">;

export type ClipDraft = {
  kind: TransferReference["source"];
  start: string;
  end: string;
  draft?: string;
  reference?: TransferReference;
};

export type Trial = { id: string; sampleFirst: boolean; revealed: boolean; recipe?: TransferChoice };

export type TransferDraft = {
  lang: keyof typeof samples;
  texts: Partial<Record<keyof typeof samples, string>>;
  updated: number;
  name: string;
  linked: boolean;
  variant: string;
  fragment: ClipDraft | null;
  editingClip: boolean;
  mode: DraftMode | null;
  automatic: boolean;
  trials: Trial[];
  comparison: Blob[];
  selected: string | null;
  positions: Map<string, number>;
};

export type TransferDrafts = Map<string, TransferDraft>;

const MAX_SESSIONS = 8;
const lifetime = 60 * 60 * 1000;

export function readDraft(drafts: TransferDrafts, identity: string) {
  const draft = drafts.get(identity);
  return draft && Date.now() - draft.updated < lifetime ? draft : undefined;
}

export function writeDraft(drafts: TransferDrafts, identity: string, draft: TransferDraft | undefined) {
  for (const key of drafts.keys()) {
    if (!readDraft(drafts, key)) drafts.delete(key);
  }
  if (!draft) {
    drafts.delete(identity);
    return;
  }
  drafts.delete(identity);
  drafts.set(identity, draft);
  if (drafts.size > MAX_SESSIONS) {
    const [oldest] = [...drafts].reduce((a, b) => a[1].updated <= b[1].updated ? a : b);
    drafts.delete(oldest);
  }
}
