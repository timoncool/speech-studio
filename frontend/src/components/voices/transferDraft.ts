import type samples from "../../data/voiceTransferSamples.json";
import type { TransferReference } from "../../lib/api";

export type ClipDraft = {
  kind: TransferReference["source"];
  start: string;
  end: string;
  draft?: string;
  reference?: TransferReference;
};

export type Trial = { id: string; sampleFirst: boolean; revealed: boolean };

export type TransferDraft = {
  lang: keyof typeof samples;
  text: string;
  name: string;
  linked: boolean;
  variant: string;
  fragment: ClipDraft | null;
  editingClip: boolean;
  trials: Trial[];
  selected: string | null;
  positions: Map<string, number>;
};

export type TransferDrafts = Map<string, TransferDraft>;
