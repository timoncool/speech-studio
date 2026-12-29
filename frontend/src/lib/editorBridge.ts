import { useEffect, useLayoutEffect, useRef } from "react";

// Older responses and diagnostics can contain a serialized record inside a string.
const privateRecord = /(?:^|[^\w])(?:ipa|phonemes?|pronunciation|performance|reading_?revisions?|(?:api_?|access_?|refresh_?)?tokens?|api_?key|password|secret)\b[\s"'\\]*[:=]|\bbearer\s+\S+|<\/?(?:ruby|rt|rp|rtc)\b|data-mcp-secret/i;
// A collection name followed by a prose colon is not a serialized key or payload.
const serializedCollection = /\b(?:readings?|records?|entries|steps)\b(?:[\s\\]*["']\s*[:=]|\s*=|\s*:\s*[[{"'\\])/i;

export function publicText(text: string): string {
  return privateRecord.test(text) || serializedCollection.test(text) ? "" : text;
}

function record(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

// Only scalar leaves cross this boundary. In particular, never serialize an opaque object's toJSON.
function fields(value: unknown, names: string[]): Record<string, unknown> {
  const result: Record<string, unknown> = {};
  if (!record(value)) return result;
  for (const name of names) {
    const item = value[name];
    if (typeof item === "string") result[name] = publicText(item);
    else if (item === null || typeof item === "number" || typeof item === "boolean") result[name] = item;
  }
  return result;
}

function isId(value: unknown): boolean {
  return typeof value === "number" || (typeof value === "string" && !!publicText(value));
}

export function publicEditorState(state: Record<string, unknown>): Record<string, unknown> {
  const result = fields(state, ["name", "duration", "selected_words", "time", "playing", "working", "voicing"]);
  if ((state.kind ?? current?.kind) === "speech" && typeof state.editor_token === "string"
    && publicText(state.editor_token) && Number.isSafeInteger(state.base_rev) && Number(state.base_rev) >= 0) {
    result.editor_token = state.editor_token;
    result.base_rev = state.base_rev;
  }
  if (Array.isArray(state.selected)) result.selected = state.selected.filter(isId);
  if (Array.isArray(state.blocks)) {
    result.blocks = state.blocks.filter(record).map((block) => {
      const item = fields(block, ["id", "speaker", "text", "state", "hidden", "active"]);
      if (Array.isArray(block.takes)) item.takes = block.takes.filter((take) => typeof take === "number");
      return item;
    });
  }
  if (Array.isArray(state.lines)) {
    result.lines = state.lines.filter(record).map((line) => fields(line, ["id", "speaker", "text", "start", "end", "hidden"]));
  }
  return result;
}

function playerState(value: unknown) {
  const state = fields(value, ["playing", "take", "paused", "position", "duration", "volume", "rate", "loop"]);
  if (record(value) && Array.isArray(value.queued)) state.queued = value.queued.filter(isId);
  return state;
}

export function publicCommandResult(command: string, value: unknown): unknown {
  if (!record(value)) return null;
  switch (command) {
    case "editor_state":
      return {
        ...fields(value, ["mode"]),
        open: record(value.open) ? { ...fields(value.open, ["kind", "pid"]), ...publicEditorState(value.open) } : null,
      };
    case "editor_open": return fields(value, ["opened", "kind", "name"]);
    case "editor_select": return fields(value, ["selected", "pid"]);
    case "player_state":
      return {
        voice: record(value.voice) ? fields(value.voice, ["name", "position", "duration"]) : null,
        editor: record(value.editor) ? { ...fields(value.editor, ["kind", "pid"]), ...playerState(value.editor) } : null,
      };
    case "player_play":
      return { playing: { ...playerState(value.playing), ...fields(value.playing, ["voice"]) } };
    case "player_seek":
    case "player_pause":
    case "player_set":
      return { ...playerState(value), ...fields(value, ["voice"]) };
    case "navigate": return fields(value, ["screen"]);
    case "open_settings":
    case "open_help": return fields(value, ["open", "section"]);
    case "notify": return fields(value, ["shown"]);
    case "screenshot": return fields(value, ["image", "mime", "text"]);
    default: return fields(value, ["text"]);
  }
}

/** What the open editor (a Speech project or a Listening recording) tells the agent's editor_* commands. */
export type OpenEditor = {
  kind: "speech" | "listening";
  pid: string;
  /** What the agent reads: the project's name, its blocks or lines, what is selected and playing. */
  state: () => Record<string, unknown>;
  /** Selects a block or a line by id and brings it into view; false when there is none. */
  select: (id: string) => boolean;
  proposeEdits?: (plan: EditProposal) => { plan_id: string; status: "pending"; count: number };
  /** The editor's player, for the agent's player_* commands. */
  player: EditorPlayer;
};

export type EditProposal = {
  plan_id: string;
  editor_token: string;
  base_rev: number;
  edits: { chapter_id: string; block_id: string; start: number; end: number; before: string; after: string }[];
};

/** What the agent asks the open editor's player to play: a block or a line, from it on, or from a moment. */
export type PlayRequest = { id?: string; on?: boolean; from?: number; take?: number };

/** Each throws the bridge's error the agent reads when it cannot do what was asked. */
export type EditorPlayer = {
  state: () => Record<string, unknown>;
  play: (asked: PlayRequest) => void;
  pause: () => void;
  seek: (seconds: number) => void;
  set: (settings: { volume?: number; rate?: number; loop?: boolean }) => void;
};

let current: OpenEditor | null = null;

export const openEditor = (): OpenEditor | null => current;

/** Publishes the editor while the calling component is mounted, always with its latest closures. */
export function usePublishEditor(editor: OpenEditor): void {
  const latest = useRef(editor);
  useLayoutEffect(() => {
    latest.current = editor;
  });
  const { kind, pid } = editor;
  useEffect(() => {
    const published: OpenEditor = {
      kind,
      pid,
      state: () => latest.current.state(),
      select: (id) => latest.current.select(id),
      get proposeEdits() {
        return current === published && kind === "speech" && latest.current.pid === pid ? latest.current.proposeEdits : undefined;
      },
      player: {
        state: () => latest.current.player.state(),
        play: (asked) => latest.current.player.play(asked),
        pause: () => latest.current.player.pause(),
        seek: (seconds) => latest.current.player.seek(seconds),
        set: (settings) => latest.current.player.set(settings),
      },
    };
    current = published;
    return () => {
      if (current === published) current = null;
    };
  }, [kind, pid]);
}
