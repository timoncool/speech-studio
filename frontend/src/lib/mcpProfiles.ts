import { ApiError, getCoded, sendCoded } from "./api";

const route = "/mcp/profiles";
const builtins = new Set(["full", "live", "audiobook", "transcription", "voice-lab", "podcast"]);
const validId = /^[a-z][a-z0-9-]*$/;

export type Profile = {
  id: string;
  base: string | null;
  tools: string[];
  instructions: string;
  instruction_bytes: number;
  schema_bytes: number;
};
export type CustomProfile = Pick<Profile, "id" | "tools" | "instructions"> & { base: string };
export type Profiles = { revision: string; default: string; available: string[]; profiles: Profile[] };
type Replacement = { revision: string; default: string; custom: CustomProfile[] };

function names(value: unknown): value is string[] {
  return Array.isArray(value) && value.every(name => typeof name === "string" && name.trim() !== "")
    && value.length === new Set(value).size;
}

function snapshot(data: Profiles): Profiles {
  if (!data || typeof data.revision !== "string" || !data.revision || !names(data.available)
    || !Array.isArray(data.profiles) || data.profiles.some(p => !p || typeof p.id !== "string" || !validId.test(p.id)
      || (p.base === null ? !builtins.has(p.id) : builtins.has(p.id) || !builtins.has(p.base))
      || !names(p.tools) || !p.tools.length || p.tools.some(name => name === "studio_batch" ? p.base !== null : !data.available.includes(name))
      || typeof p.instructions !== "string" || !Number.isSafeInteger(p.instruction_bytes) || p.instruction_bytes < 0
      || !Number.isSafeInteger(p.schema_bytes) || p.schema_bytes < 0)
    || !names(data.profiles.map(p => p.id)) || !data.profiles.some(p => p.id === data.default)
    || data.profiles.some(p => p.base !== null && !data.profiles.some(source => source.id === p.base))) {
    throw new ApiError("invalid_snapshot", "");
  }
  return data;
}

export const readProfiles = () => getCoded<Profiles>(route).then(snapshot);
export const replaceProfiles = (body: Replacement) => sendCoded<Profiles>("PUT", route, body).then(snapshot);

export function customProfiles(data: Profiles): CustomProfile[] {
  return data.profiles.flatMap(({ id, base, tools, instructions }) =>
    base === null ? [] : [{ id, base, tools, instructions }]);
}

export function profileJson({ id, base, tools, instructions }: Profile, copy = false): string {
  return JSON.stringify(copy
    ? { id: "", base: id, tools: tools.filter(name => name !== "studio_batch"), instructions }
    : { id, base, tools, instructions }, null, 2);
}

const path = /^(?:[a-z]:[\\/]|[.~]{0,2}[\\/]|file:|\S+[\\/]\S+$|\S+\.(?:txt|md|json|cmd|bat|ps1|sh)$)/i;
const absolutePath = /(?:^|[\s"'(=])(?:[a-z]:[\\/]|file:[\\/]|\\\\|\/\S)/i;
const command = /\$\{|\$\(|\{\{|%[\p{Alphabetic}\p{M}\p{Nd}\p{Pc}\p{Join_Control}]+%|^(?:cmd(?:\.exe)?\s+\/c|(?:powershell|pwsh|bash|sh|npx|node|python)(?:\.exe)?)\s/iu;

export function parseDraft(text: string, data: Profiles, original: string | null):
  CustomProfile | "invalidJson" | "invalidId" | "invalidBase" | "invalidTools" | "invalidInstructions" {
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    return "invalidJson";
  }
  if (!value || typeof value !== "object" || Array.isArray(value)
    || Object.keys(value).some(key => !["id", "base", "tools", "instructions"].includes(key))) return "invalidJson";
  const { id, base, tools, instructions } = value as Record<string, unknown>;
  if (typeof id !== "string" || !validId.test(id) || builtins.has(id)
    || (id !== original && (original === data.default || data.profiles.some(p => p.id === id)))) return "invalidId";
  if (typeof base !== "string" || !data.profiles.some(p => p.base === null && p.id === base)) return "invalidBase";
  if (!names(tools) || !tools.length || tools.some(name => name === "studio_batch" || !data.available.includes(name))) return "invalidTools";
  if (typeof instructions !== "string") return "invalidInstructions";
  const note = instructions.trim();
  if (!note || path.test(note) || absolutePath.test(note) || command.test(note)) return "invalidInstructions";
  return { id, base, tools, instructions };
}

const SERVER_NAME = "speech-studio";
export const CLAUDE = "Claude Code";
export const clients = ["claude", "cursor", "opencode"] as const;
export type Client = typeof clients[number];

export function profileUrl(address: string, selected: string): string {
  const url = new URL(address);
  url.username = "";
  url.password = "";
  url.hash = "";
  url.search = "";
  if (selected) url.searchParams.set("profile", selected);
  return url.href;
}

export const claudeCommand = (url: string) => `claude mcp add --transport http ${SERVER_NAME} "${url}"`;

export function clientConfig(client: Client, url: string, profile: Profile | undefined, data: Profiles | null): string | null {
  if (client === "claude") return JSON.stringify({ mcpServers: { [SERVER_NAME]: { type: "http", url } } }, null, 2);
  if (client === "cursor") return JSON.stringify({ mcpServers: { [SERVER_NAME]: { url } } }, null, 2);
  if (!profile || !data) return null;

  const normalize = (name: string) => name.replace(/[^a-zA-Z0-9_-]/gu, "_");
  const known = new Set([...data.available, ...profile.tools]);
  const normalized = new Map<string, string>();
  for (const name of known) {
    const action = normalize(name);
    normalized.set(action, normalized.has(action) ? "" : name);
  }
  const permissions = [{ action: `${SERVER_NAME}_*`, resource: "*", effect: "deny" }];
  for (const name of profile.tools) {
    // A hidden tool can collide with a visible one after OpenCode normalizes the action.
    const action = normalize(name);
    if (/[*?[\]{}]/.test(name) || normalized.get(action) !== name) return null;
    permissions.push({ action: `${SERVER_NAME}_${action}`, resource: "*", effect: "ask" });
  }
  return JSON.stringify({
    mcp: { servers: { [SERVER_NAME]: { type: "remote", url, oauth: false } } },
    permissions,
  }, null, 2);
}
