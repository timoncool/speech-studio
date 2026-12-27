export const modes = ["base", "base-ru", "custom", "design"] as const;
export type Quant = "Q4_K_M" | "Q8_0";
export type ModeKey = "supertonic" | `qwen-${typeof modes[number]}:${Quant}`;
const roles = ["library", "module", "server", "runtime", "codec", "talker", "stress", "graph", "config", "style", "license"] as const;
const reasons = ["backend_unavailable", "external_server_missing", "unsupported_platform", "missing_pin", "missing_status", "invalid_pin_path"] as const;
export type Requirement = {
  target?: string;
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
      && Number.isSafeInteger(p.bytes) && (p.external ? p.role === "server" && p.destRel === null && !p.missing && p.bytes === 0
        : typeof p.destRel === "string" && p.destRel && p.bytes > 0))) return null;
  const present = new Set(row.parts.map(p => p.role));
  const native = key.startsWith("qwen-custom:") || key.startsWith("qwen-design:");
  const required: Requirement["parts"][number]["role"][] = key === "supertonic"
    ? ["server", "graph", "config", "style", "license"]
    : [native ? "library" : "server", "codec", "talker"];
  if (key.startsWith("qwen-base-ru:")) required.push("stress");
  const cuda = row.backend === "cuda12" || row.backend === "cuda13";
  if (native && (cuda || row.backend === "vulkan")) required.push("module");
  if (cuda && !row.parts.some(p => p.external)) required.push("runtime");
  if (required.some(role => !present.has(role)) || row.parts.some(p => !required.includes(p.role))
    || new Set(row.parts.map(p => p.destRel)).size !== row.parts.length) return null;
  if (key === "supertonic") {
    const count = (role: typeof roles[number]) => row.parts.filter(p => p.role === role).length;
    if (count("graph") !== 4 || count("config") !== 2 || count("style") !== 10 || count("license") !== 1) return null;
  }
  const missing = row.parts.filter(p => p.missing);
  if (row.state !== (missing.length ? "missing" : "ready")
    || row.downloadBytes !== missing.reduce((sum, p) => sum + p.bytes, 0)) return null;
  return row;
}
