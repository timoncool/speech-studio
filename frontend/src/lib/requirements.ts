export const modes = ["base", "base-ru", "custom", "design"] as const;
export type Quant = "Q4_K_M" | "Q8_0";
export type ModeKey = "supertonic" | `qwen-${typeof modes[number]}:${Quant}`;
const roles = ["library", "module", "server", "runtime", "codec", "talker", "stress", "graph", "config", "style", "license"] as const;
const reasons = ["backend_unavailable", "external_server_missing", "unsupported_platform", "missing_pin", "missing_status", "invalid_pin_path"] as const;
export type Requirement = {
  key: ModeKey;
  backend: "cpu" | "vulkan" | "cuda12" | "cuda13" | "metal" | null;
  state: "ready" | "missing" | "blocked";
  reason: string | null;
  parts: {
    role: typeof roles[number]; componentId: string; destRel: string | null;
    bytes: number; missing: boolean; external: boolean;
  }[];
  downloadBytes: number;
};

export function reasonKey(reason: string | null) {
  return reasons.find(r => r === reason) ?? "unknown";
}

export function requirementFor(rows: Requirement[], key: ModeKey) {
  if (!Array.isArray(rows)) return null;
  const matches = rows.filter(row => row?.key === key);
  if (matches.length !== 1) return null;
  const row = matches[0];
  if (row.state === "blocked") return row;
  if (!row.backend || !["cpu", "vulkan", "cuda12", "cuda13", "metal"].includes(row.backend)
    || row.reason !== null || !Array.isArray(row.parts) || !row.parts.length
    || !row.parts.every(p => p && roles.includes(p.role) && typeof p.componentId === "string" && p.componentId
      && typeof p.missing === "boolean" && typeof p.external === "boolean"
      && Number.isSafeInteger(p.bytes) && (p.external ? p.destRel === null && !p.missing && p.bytes === 0
        : typeof p.destRel === "string" && p.destRel && p.bytes > 0))) return null;
  const missing = row.parts.filter(p => p.missing);
  if (row.state !== (missing.length ? "missing" : "ready")
    || row.downloadBytes !== missing.reduce((sum, p) => sum + p.bytes, 0)) return null;
  return row;
}
