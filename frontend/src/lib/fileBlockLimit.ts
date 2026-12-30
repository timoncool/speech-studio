export type FileBlockLimit = { enabled: boolean; value: string; storageError?: boolean };
export type BlockLimitSource = "text" | "files" | "book";

export function blockOptions(limit: FileBlockLimit, split: "paragraphs" | "lines" | "blank" | "markers" = "paragraphs"): { block_chars?: number } | null {
  if (!limit.enabled || split !== "paragraphs") return {};
  const chars = Number(limit.value);
  return /^\d+$/.test(limit.value) && Number.isSafeInteger(chars) && chars > 0 ? { block_chars: chars } : null;
}

export function readBlockLimit(source: BlockLimitSource): FileBlockLimit {
  const initial = { enabled: false, value: "400" };
  try {
    const saved = localStorage.getItem(`speech.start.${source}.blockChars`);
    if (saved === null) return initial;
    const parsed: unknown = JSON.parse(saved);
    if (parsed && typeof parsed === "object" && "enabled" in parsed && typeof parsed.enabled === "boolean"
      && "value" in parsed && typeof parsed.value === "string" && blockOptions({ enabled: true, value: parsed.value })) {
      return { enabled: parsed.enabled, value: parsed.value };
    }
    return { ...initial, storageError: true };
  } catch {
    return { ...initial, storageError: true };
  }
}

export function saveBlockLimit(source: BlockLimitSource, { enabled, value }: FileBlockLimit): FileBlockLimit {
  if (!blockOptions({ enabled: true, value })) {
    if (enabled) return { enabled, value };
    value = "400";
  }
  try {
    localStorage.setItem(`speech.start.${source}.blockChars`, JSON.stringify({ enabled, value }));
    return { enabled, value };
  } catch {
    return { enabled, value, storageError: true };
  }
}
