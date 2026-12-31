/**
 * The page's side of the MCP bridge: an agent connected to the studio's MCP server sees this window and
 * works in it like the user, who watches every step - a picture of the window, its controls, clicks and
 * typing, and the editor's own commands (select a line, edit it, cut and join lines on the timeline, play,
 * restyle, export). The service streams each command here and waits for the answer this page posts back
 * by the command's id; the same stream says what changed behind the window, and the screens read it again.
 *
 * Commands that belong to a screen are answered by that screen through `useBridgeCommand` while it is
 * mounted. What the agent is told is English, as the tools' own descriptions are; what the user sees of it
 * goes through i18n in the components.
 */
import { useEffect, useLayoutEffect, useRef } from "react";
import { domToJpeg } from "modern-screenshot";
import { BASE, resetProjectRevisions, WINDOW_ID } from "./api";
import { publicCommandResult, publicText } from "./editorBridge";

export type BridgeArgs = Record<string, unknown>;
type Handler = (args: BridgeArgs) => unknown;

const handlers = new Map<string, Handler>();
let streamWindow: number | undefined;
export const bridgeWindow = () => streamWindow;
export const PERFORMANCE_REVIEW = "performance_review";
export const PRONUNCIATION_REVIEW = "pronunciation_review";
const streamListeners = new Set<() => void>();
export function subscribeWindow(listener: () => void) {
  streamListeners.add(listener);
  return () => { streamListeners.delete(listener); };
}

/** Answers a command while the calling component is mounted. */
export function useBridgeCommand(command: string, handler: Handler): void {
  const latest = useRef(handler);
  useLayoutEffect(() => {
    latest.current = handler;
  });
  useEffect(() => {
    const run: Handler = (args) => latest.current(args);
    handlers.set(command, run);
    return () => {
      if (handlers.get(command) === run) handlers.delete(command);
    };
  }, [command]);
}


// ---------------------------------------------------------------- what the agent is told

const MESSAGES = {
  no_ref: () => "No such element on the page now; call ui_read_page again, refs change when the page does.",
  no_label: () => "No control with that label is visible; call ui_read_page to see what is.",
  no_target: () => "Name the control by ref (from ui_read_page) or by its label in text.",
  not_text: () => "That element does not take text.",
  not_list: () => "That element is not a list; use ui_click on its options.",
  person_only: () => "Only the person turns the microphone on, with their own click in the window; ask them to.",
  author_only: () => "Only the author can detach a take in the editor.",
  no_option: (a: BridgeArgs) => `No such option; the list has ${a.options}.`,
  hidden: () => "The studio's window is hidden - minimised or covered by other windows - so it draws nothing to copy. Ask the user to bring it to the front, or use ui_read_page, which works either way.",
  no_screen: (a: BridgeArgs) => `The window cannot do "${a.command}" on the screen it shows now; open the screen it belongs to first (editor_open for a project's editor).`,
  unknown_field: (a: BridgeArgs) => `${a.command} does not take ${a.field}; it takes ${a.known}.`,
  missing: (a: BridgeArgs) => `${a.command} needs ${a.field}.`,
  bad_value: (a: BridgeArgs) => `${a.field} of ${a.command} must be ${a.expected}.`,
  no_line: (a: BridgeArgs) => `No block or line ${a.id} in the open project; editor_state, project_get or listen_get lists them.`,
  no_project: (a: BridgeArgs) => `No project ${a.pid}: ${a.reason}. projects_list names them.`,
  failed: (a: BridgeArgs) => `${a.command} failed: ${a.reason}`,
  no_take: (a: BridgeArgs) => `Block ${a.id} has no take yet: voice it first (project_synth), or play it with on true to voice it and play from it.`,
  nothing_plays: () => "Nothing plays in this project: player_play a block first.",
  not_loaded: () => "The recording's sound is not loaded yet; call the tool again.",
  no_such_take: (a: BridgeArgs) => `Block ${a.id} has no take ${a.take}: editor_state lists its takes.`,
  listening_take: () => "take is a take of a Speech project's block; a Listening recording has none.",
  speech_from: () => "from is a moment of a Listening recording; in a Speech project name the block by id.",
  listening_on: () => "on plays a Speech project from a block on; in a recording play a line (id) or from a moment (from).",
} as const;

export type BridgeErrorCode = keyof typeof MESSAGES;

class BridgeError extends Error {}

/** An error the agent reads as the tool's answer. */
export function bridgeError(code: BridgeErrorCode, params: BridgeArgs = {}): Error {
  const message = publicText(MESSAGES[code](params));
  return new BridgeError(message || "The command failed with private details.");
}

/** The command's arguments, refusing one it does not take: a misspelt field must not pass unseen. */
export function takeArgs(command: string, args: BridgeArgs, known: readonly string[]): BridgeArgs {
  for (const field of Object.keys(args)) {
    if (!known.includes(field)) throw bridgeError("unknown_field", { command, field, known: known.join(", ") || "nothing" });
  }
  return args;
}

/** A number argument, or undefined when it is not given. */
export function numberArg(command: string, args: BridgeArgs, field: string): number | undefined {
  const value = args[field];
  if (value === undefined || value === null) return undefined;
  if (typeof value !== "number" || !Number.isFinite(value)) throw bridgeError("bad_value", { command, field, expected: "a number" });
  return value;
}

/** A yes-or-no argument, or undefined when it is not given. */
export function boolArg(command: string, args: BridgeArgs, field: string): boolean | undefined {
  const value = args[field];
  if (value === undefined || value === null) return undefined;
  if (typeof value !== "boolean") throw bridgeError("bad_value", { command, field, expected: "true or false" });
  return value;
}

/** A text argument, or undefined when it is not given. */
export function textArg(command: string, args: BridgeArgs, field: string): string | undefined {
  const value = args[field];
  if (value === undefined || value === null) return undefined;
  if (typeof value !== "string") throw bridgeError("bad_value", { command, field, expected: "text" });
  return value;
}

/** A failure of the studio (a refused edit, a lost connection) as the command's answer. */
export function failed(command: string, problem: unknown): Error {
  return bridgeError("failed", { command, reason: problem instanceof BridgeError ? problem.message : "the studio refused the operation" });
}

// ---------------------------------------------------------------- showing the user what the agent does

/** Every command the agent runs in the window, for the page to show it (see BridgeHost). */
export const AGENT_ACTION = "speech:agent-action";

function announce(command: string, args: BridgeArgs): void {
  window.dispatchEvent(new CustomEvent(AGENT_ACTION, { detail: { command, args } }));
}

const FLASH = "mcp-agent-target";

/** Marks an element the agent acts on, for a moment, so the user sees where it acts. */
export function flash(element: Element | null | undefined): void {
  if (!element) return;
  element.classList.remove(FLASH);
  void (element as HTMLElement).offsetWidth;
  element.classList.add(FLASH);
  window.setTimeout(() => element.classList.remove(FLASH), 1800);
}

/** Brings the element matching `selector` into view and marks it, once the page has drawn it (within half a second). */
export function showElement(selector: string): void {
  let frames = 30;
  const look = () => {
    const element = document.querySelector(selector);
    if (!element) {
      if (--frames > 0) window.requestAnimationFrame(look);
      return;
    }
    element.scrollIntoView({ block: "center", behavior: "smooth" });
    flash(element);
  };
  window.requestAnimationFrame(look);
}

// ---------------------------------------------------------------- what is on screen

const INTERACTIVE = 'button, a[href], input, textarea, select, summary, [role="button"], [role="tab"], [role="menuitem"], [role="option"], [role="checkbox"], [role="switch"], [role="slider"], [contenteditable="true"], [data-mcp-context]';

/** The mark of a field whose value the agent never reads, even while its show button reveals it to the user. */
export const SECRET = "data-mcp-secret";

/** Mark the base-text region with this attribute and its non-ruby annotations with the value "hint". */
export const PRONUNCIATION = "data-mcp-pronunciation";
const annotated = `ruby, [${PRONUNCIATION}], [data-ipa]`;
const hints = `rt, rp, rtc, [${PRONUNCIATION}="hint"], [role="tooltip"], [data-ipa-hint]`;
const hidden = `${hints}, [hidden], [aria-hidden="true"], input[type="hidden"], script`;
const excluded = `${hidden}, [${SECRET}], input[type="password"]`;

function hiddenByStyle(element: Element): boolean {
  // Screenshot clones are detached and carry computed styles inline.
  const style = element.isConnected ? getComputedStyle(element) : element instanceof HTMLElement ? element.style : null;
  return style?.display === "none" || style?.visibility === "hidden";
}

function closed(element: Element): boolean {
  if (element.closest(excluded)) return true;
  for (let node: Element | null = element; node; node = node.parentElement) {
    if (hiddenByStyle(node)) return true;
  }
  return false;
}

function publicControl(element: Element): boolean {
  if (element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement) {
    return !hiddenByStyle(element) && !element.matches(hidden) && !(element.parentElement && closed(element.parentElement));
  }
  return !closed(element);
}

function hasHints(element: Element): boolean {
  if (element.closest(annotated)) return true;
  if (element instanceof HTMLSelectElement) return false;
  return !!element.querySelector(`${annotated}, ${hints}, [${SECRET}]:not(input):not(textarea)`);
}

function attribute(element: Element, name: string): string {
  if (element.hasAttribute(SECRET) && name !== "aria-label" && name !== "aria-labelledby") return "";
  return hasHints(element) ? "" : publicText(element.getAttribute(name) || "");
}

function rowName(element: Element): string {
  const holder = element.closest("[data-mcp-context], [data-mcp-row]");
  return holder ? attribute(holder, holder.hasAttribute("data-mcp-context") ? "data-mcp-context" : "data-mcp-row") : "";
}

function visible(element: Element): boolean {
  if (!publicControl(element)) return false;
  // a closed <details> keeps a box for its content, though nothing but its summary is drawn
  const folded = element.closest("details:not([open])");
  if (folded && !element.closest("summary")) return false;
  const box = element.getBoundingClientRect();
  return box.width !== 0 && box.height !== 0;
}

/** The name of a lucide icon a button shows instead of words. */
function iconName(element: Element): string {
  const iconElement = element.querySelector("svg");
  if (!iconElement || iconElement.closest(`${hints}, [${SECRET}]`)) return "";
  const classes = iconElement.getAttribute("class") ?? "";
  const icon = classes.split(/\s+/).find((name) => name.startsWith("lucide-"));
  return icon ? `${icon.slice("lucide-".length).replace(/-/g, " ")} icon` : "";
}

/** The text written next to a field: a label, a heading, a caption before it. */
function nearbyText(element: Element): string {
  let node: Element | null = element;
  for (let depth = 0; depth < 2 && node; depth += 1) {
    for (let sibling = node.previousElementSibling; sibling; sibling = sibling.previousElementSibling) {
      if (sibling.matches(INTERACTIVE) || sibling.querySelector(INTERACTIVE) || sibling.matches("h1, h2") || sibling.querySelector("h1, h2")) continue;
      const text = textOf(sibling, false);
      if (text && text.length <= 80) return text;
    }
    node = node.parentElement;
  }
  return "";
}

function baseText(node: Node, separator: string, skipFields = false, range?: Range): string {
  if (range && !range.intersectsNode(node)) return "";
  if (node instanceof Text) {
    const start = node === range?.startContainer ? range.startOffset : 0;
    const end = node === range?.endContainer ? range.endOffset : node.length;
    return node.data.slice(start, end);
  }
  if (node instanceof Element) {
    if (closed(node) || node.matches("style") || (skipFields && node.matches("select, textarea, input, button, [role='listbox']"))) return "";
    if (node.matches("br")) return "\n";
  }
  return Array.from(node.childNodes, (child) => baseText(child, separator, skipFields, range)).join(separator);
}

/** Adjacent captions are words apart, but a ruby can mark just part of a word. */
function textOf(element: Element | null, separate = true, skipFields = false): string {
  if (!element) return "";
  const separator = separate && !hasHints(element) ? " " : "";
  return publicText(baseText(element, separator, skipFields)).replace(/\s+/g, " ").trim();
}

/** A <label>'s own words, without the text of the fields it wraps (a list's options, a field's value). */
function labelText(tag: HTMLLabelElement): string {
  return textOf(tag, true, true);
}

export function label(element: Element): string {
  if (!publicControl(element)) return "";
  const named = attribute(element, "aria-labelledby").split(/\s+/).filter(Boolean)
    .map((id) => textOf(document.getElementById(id), false)).join(" ").trim();
  if (named) return named.slice(0, 80);
  const own = attribute(element, "aria-label");
  if (own) return own.slice(0, 80);
  const title = attribute(element, "title");
  if (element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement || element instanceof HTMLSelectElement) {
    const tied = element.labels?.[0] ? labelText(element.labels[0]) : "";
    return (tied || title || nearbyText(element) || attribute(element, "placeholder")).slice(0, 80);
  }
  return (textOf(element) || title || iconName(element) || nearbyText(element)).slice(0, 80);
}

let nextRef = 1;
const refs = new WeakMap<Element, string>();

function refOf(element: Element): string {
  const existing = refs.get(element);
  if (existing) return existing;
  const ref = `e${nextRef++}`;
  refs.set(element, ref);
  return ref;
}

/** The dialog on top, when one is open: its controls are what the user can reach. A backdrop without controls is none. */
function openDialog(): Element | null {
  const dialogs = Array.from(document.querySelectorAll('[role="dialog"], [role="alertdialog"], [aria-modal="true"], .fixed.inset-0'))
    .filter((element) => visible(element) && element.querySelector(INTERACTIVE) !== null);
  return dialogs.length ? dialogs[dialogs.length - 1] : null;
}

/**
 * A key or a password: the agent's answers go to its model's provider, so of such a field it learns only
 * whether it is filled.
 */
function secret(element: Element): boolean {
  return (element instanceof HTMLInputElement && element.type === "password") || element.hasAttribute(SECRET);
}

/**
 * Marks the chosen option of every list in a copy of the page: the copy carries a list's value only as its
 * value attribute, which a drawn list ignores, so it would show its first option.
 */
export function showChosenOptions(cloned: Node): void {
  if (!(cloned instanceof Element)) return;
  const lists = cloned instanceof HTMLSelectElement ? [cloned] : Array.from(cloned.querySelectorAll("select"));
  for (const list of lists) {
    const value = list.getAttribute("value");
    if (value === null) continue;
    for (const option of Array.from(list.options)) {
      if (option.value === value) option.setAttribute("selected", "");
      else option.removeAttribute("selected");
    }
  }
}

/** Draws a secret field of a copy of the page masked, as a password field is. */
export function maskSecret(cloned: Node): void {
  if (cloned instanceof HTMLInputElement && cloned.hasAttribute(SECRET)) cloned.setAttribute("type", "password");
}

function prepareScreenshot(cloned: Node): void {
  if (!(cloned instanceof Element)) return;
  showChosenOptions(cloned);
  // Collect both sets before removing any attributes: a hidden node can itself be a region.
  const marked = Array.from(cloned.querySelectorAll(`${excluded}, [style]`))
    .filter((element) => element.matches(excluded) || hiddenByStyle(element));
  if (cloned.matches(excluded) || hiddenByStyle(cloned)) marked.unshift(cloned);
  const regions = Array.from(cloned.querySelectorAll(annotated));
  if (cloned.matches(annotated)) regions.unshift(cloned);
  for (const region of regions) {
    for (const part of [region, ...Array.from(region.querySelectorAll("*"))]) {
      for (const name of part.getAttributeNames()) {
        if (name !== "style") part.removeAttribute(name);
      }
    }
    for (let parent = region.parentElement; parent; parent = parent.parentElement) {
      for (const name of ["aria-label", "aria-description", "title", "data-mcp-context", "data-mcp-row", "data-mcp-page"]) parent.removeAttribute(name);
    }
  }
  // Per-node hooks can run before the secret's text children have been cloned.
  for (const element of marked) {
    if (element instanceof HTMLOptionElement) element.closest("select")?.removeAttribute("value");
    if (element !== cloned && element.matches("rt, rp, rtc")) {
      element.remove();
      continue;
    }
    // Removing dimensions turns an empty aria-hidden icon into a 300×150
    // replaced element. Keep only its numeric footprint, never its content.
    const icon = element instanceof SVGSVGElement && element.getAttribute("aria-hidden") === "true";
    const size = (axis: "width" | "height") => {
      const raw = icon && (element.style[axis] || element.getAttribute(axis));
      return raw && /^\d+(?:\.\d+)?(?:px)?$/.test(raw) ? parseFloat(raw) : 0;
    };
    const width = size("width"), height = size("height");
    element.replaceChildren();
    for (const name of element.getAttributeNames()) element.removeAttribute(name);
    if (icon) {
      element.setAttribute("width", String(width));
      element.setAttribute("height", String(height));
    }
    if (element instanceof HTMLInputElement) element.type = "password";
    if (element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement) element.value = "";
  }
}

function copyBaseText(event: ClipboardEvent): void {
  if (!event.clipboardData || event.defaultPrevented) return;
  if (event.target instanceof Element && event.target.closest("input, textarea")) return;
  const selection = document.getSelection();
  if (!selection || selection.isCollapsed || selection.rangeCount !== 1) return;
  const range = selection.getRangeAt(0);
  const common = range.commonAncestorContainer;
  const root = common instanceof Element ? common : common.parentElement;
  const privateText = `${annotated}, [data-author-request]`;
  if (!root || !(root.closest(privateText) || Array.from(root.querySelectorAll(privateText)).some((node) => range.intersectsNode(node)))) return;
  // A cloned fragment loses ancestor selectors and inherited visibility at both endpoints.
  const text = baseText(root, "", false, range);
  event.clipboardData.setData("text/plain", text);
  event.preventDefault();
}

function publicOptions(element: HTMLSelectElement): HTMLOptionElement[] {
  return Array.from(element.options).filter((option) => {
    if (closed(option) || hasHints(option) || option.querySelector(hidden)) return false;
    return publicText(option.value) === option.value;
  });
}

/** A field's value, as a line of the page shows it. */
function valueOf(element: Element, limit = 160): string | null {
  if (element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement) {
    if (secret(element)) return element.value ? "filled" : "empty";
    if (element instanceof HTMLInputElement && (element.type === "checkbox" || element.type === "radio")) return element.checked ? "checked" : "unchecked";
    return JSON.stringify(publicText(element.value).slice(0, limit));
  }
  if (element instanceof HTMLSelectElement) {
    const selected = publicOptions(element).find((option) => option.selected);
    return JSON.stringify(selected ? selected.value.slice(0, limit) : "");
  }
  return null;
}

/**
 * Every visible control, one line each, with the ref the other commands take. The controls of a row of a
 * list (a block of a Speech project, a line of a Listening transcript) read as one line named by the row.
 */
export function readPage(): string {
  const lines: string[] = [];
  const optionLists = new Map<string, string>();
  const page = document.querySelector("[data-mcp-page]");
  const title = (page && !closed(page) && attribute(page, "data-mcp-page").trim()) || textOf(document.querySelector("h1, h2"), false);
  if (title) lines.push(`Page: ${title}`);
  const dialog = openDialog();
  if (dialog) lines.push("A dialog is open; its controls are listed first, then the page behind it.");
  const scope = dialog ? [dialog, document.body] : [document.body];
  const seen = new Set<Element>();
  const rows = new Map<string, { at: number; parts: string[] }>();
  for (const root of scope) {
    for (const element of Array.from(root.querySelectorAll(INTERACTIVE))) {
      if (seen.has(element) || !visible(element)) continue;
      seen.add(element);
      const tag = element.tagName.toLowerCase();
      const kind = element.getAttribute("role") || (tag === "input" ? `input ${(element as HTMLInputElement).type}` : tag === "summary" ? "section" : tag);
      const context = rowName(element);
      const pressed = element.getAttribute("aria-checked") ?? element.getAttribute("aria-pressed") ?? element.getAttribute("aria-selected");
      const folding = tag === "summary" ? element.closest("details") : null;
      const state = folding ? (folding.open ? " open" : " closed") : pressed ? (pressed === "true" ? " on" : " off") : "";
      const disabled = (element as HTMLButtonElement).disabled ? " (disabled)" : "";
      if (context) {
        const row = rows.get(context) ?? { at: lines.length, parts: [] };
        if (!rows.has(context)) {
          rows.set(context, row);
          lines.push("");
        }
        const value = valueOf(element);
        const name = element.hasAttribute("data-mcp-context") ? "open" : label(element) || kind;
        row.parts.push(`${refOf(element)} ${name}${value === null ? "" : `=${value}`}${state}${disabled}`);
        continue;
      }
      const parts = [refOf(element), kind, JSON.stringify(label(element))];
      if (element instanceof HTMLInputElement && element.type === "range" && !secret(element)) {
        parts.push(`value=${element.value}`, `range=${element.min || 0}..${element.max || 100}`, `step=${element.step || 1}`);
      } else if (element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement) {
        const value = valueOf(element);
        if (secret(element) || value === "checked" || value === "unchecked") parts.push(String(value));
        else if (element.value) parts.push(`value=${value}`);
        else parts.push("empty");
        const placeholder = attribute(element, "placeholder");
        if (!element.value && placeholder) parts.push(`placeholder=${JSON.stringify(placeholder.slice(0, 80))}`);
      }
      if (element instanceof HTMLSelectElement) {
        const values = publicOptions(element).map((option) => option.value);
        const options = JSON.stringify(values);
        parts.push(`value=${valueOf(element, Infinity)}`);
        // Both endpoints of a range can list every block of a book. Keep the
        // actions ahead of large lists in the transport's bounded text answer.
        if (options.length > 4096) {
          const key = optionLists.get(options) ?? refOf(element);
          optionLists.set(options, key);
          parts.push(`options=${values.length} (see ${key} below)`);
        } else parts.push(`options=${options}`);
      }
      lines.push(parts.join(" ") + state + disabled);
    }
  }
  for (const [context, row] of rows) lines[row.at] = `${context}: ${row.parts.join(", ")}`;
  for (const [options, key] of optionLists) lines.push(`${key} options=${options}`);
  return lines.join("\n");
}

function find(args: BridgeArgs): HTMLElement {
  const ref = typeof args.ref === "string" ? args.ref : "";
  const text = typeof args.text === "string" ? args.text.trim().toLowerCase() : "";
  if (!ref && !text) throw bridgeError("no_target");
  let element: Element | null = null;
  if (ref) element = Array.from(document.querySelectorAll(INTERACTIVE)).find((candidate) => refs.get(candidate) === ref) ?? null;
  if (element && !publicControl(element)) element = null;
  if (!element && text) {
    // an open dialog covers the page: a label is looked for among its controls, as the user can reach only those
    const root = openDialog() ?? document.body;
    const candidates = Array.from(root.querySelectorAll(INTERACTIVE)).filter(visible);
    element = candidates.find((candidate) => label(candidate).toLowerCase() === text) ?? candidates.find((candidate) => label(candidate).toLowerCase().includes(text)) ?? null;
  }
  if (!element) throw ref ? bridgeError("no_ref", { ref }) : bridgeError("no_label", { text: args.text });
  return element as HTMLElement;
}

/** Sets a value the way typing does, so React sees it. */
/** A window in the background gets no focus events from focus() and blur(), so the bridge sends them: a field that
 * saves on blur saves, and a list that opens on focus opens, as with the user's own click. */
function focusIn(element: HTMLElement): void {
  element.focus();
  if (!document.hasFocus()) element.dispatchEvent(new FocusEvent("focusin", { bubbles: true }));
}

function focusOut(element: HTMLElement): void {
  element.blur();
  if (!document.hasFocus()) element.dispatchEvent(new FocusEvent("focusout", { bubbles: true }));
}

function setValue(element: HTMLElement, value: string): void {
  if (element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement) {
    const prototype = element instanceof HTMLInputElement ? HTMLInputElement.prototype : HTMLTextAreaElement.prototype;
    Object.getOwnPropertyDescriptor(prototype, "value")?.set?.call(element, value);
    element.dispatchEvent(new Event("input", { bubbles: true }));
    element.dispatchEvent(new Event("change", { bubbles: true }));
  } else if (element.isContentEditable) {
    element.textContent = value;
    element.dispatchEvent(new InputEvent("input", { bubbles: true }));
  } else {
    throw bridgeError("not_text");
  }
}

export const settle = () => new Promise((resolve) => setTimeout(resolve, 250));

// ---------------------------------------------------------------- what the page logged

const logged: Array<{ level: string; text: string; at: string }> = [];

function remember(level: string, parts: unknown[]): void {
  const text = publicText(parts.map((part) => {
    if (part instanceof Error) return `${part.name}: ${part.message}`;
    return typeof part === "object" || typeof part === "function" ? "[object]" : String(part);
  }).join(" "));
  if (!text) return;
  logged.push({ level, text: text.slice(0, 2000), at: new Date().toISOString() });
  if (logged.length > 100) logged.shift();
}

/** Keeps the page's errors and warnings for an agent to read. */
function watchConsole(): void {
  for (const level of ["error", "warn"] as const) {
    const original = console[level].bind(console);
    console[level] = (...parts: unknown[]) => {
      remember(level, parts);
      original(...parts);
    };
  }
  window.addEventListener("error", (event) => remember("error", [event.message, `${event.filename}:${event.lineno}`]));
  window.addEventListener("unhandledrejection", (event) => remember("error", ["unhandled rejection", event.reason]));
}

/** A picture fetched from the studio, at most `maxWidth` wide, as a JPEG the agent sees. */
export async function pictureOf(url: string, maxWidth: number): Promise<{ image: string; mime: string; width: number; height: number }> {
  const response = await fetch(url, { cache: "force-cache" });
  if (!response.ok) throw new Error(`${response.status} ${await response.text()}`);
  const bitmap = await createImageBitmap(await response.blob());
  const scale = Math.min(1, maxWidth / bitmap.width);
  const canvas = document.createElement("canvas");
  canvas.width = Math.round(bitmap.width * scale);
  canvas.height = Math.round(bitmap.height * scale);
  const context = canvas.getContext("2d");
  if (!context) throw new Error("the page cannot draw a canvas");
  context.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
  bitmap.close();
  return { image: canvas.toDataURL("image/jpeg", 0.9).replace(/^data:image\/jpeg;base64,/, ""), mime: "image/jpeg", width: canvas.width, height: canvas.height };
}

/** The line an agent reads with a frame of the editor. */
export function frameText(seconds: number, width: number, height: number): string {
  return `The editor's frame at ${seconds.toFixed(2)} s, ${width}x${height}.`;
}

const builtIn: Record<string, Handler> = {
  async screenshot(args) {
    takeArgs("ui_screenshot", args, ["max_width"]);
    // a window that is minimised or covered draws no frames, and the copy waits for one
    if (document.visibilityState === "hidden") throw bridgeError("hidden");
    const scale = Math.min(1, (numberArg("ui_screenshot", args, "max_width") ?? 1600) / window.innerWidth);
    const data = await domToJpeg(document.documentElement, { scale, quality: 0.9, width: window.innerWidth, height: window.innerHeight, backgroundColor: getComputedStyle(document.body).backgroundColor, onCloneEachNode: maskSecret, onCloneNode: prepareScreenshot });
    return { image: data.replace(/^data:image\/jpeg;base64,/, ""), mime: "image/jpeg", text: `${window.innerWidth}x${window.innerHeight} window` };
  },
  read_page: (args) => {
    takeArgs("ui_read_page", args, []);
    return { text: readPage() };
  },
  console: (args) => {
    takeArgs("ui_console", args, []);
    return { text: logged.length ? logged.map((entry) => `${entry.at} ${entry.level}: ${entry.text}`).join("\n") : "Nothing logged." };
  },
  async click(args) {
    takeArgs("ui_click", args, ["ref", "text"]);
    const element = find(args);
    if (element.closest("[data-author-unlink]")) throw bridgeError("author_only");
    if (element.closest("[data-person-only]")) throw bridgeError("person_only");
    // named before the click: a play button of a row is renamed by its own click
    const name = label(element) || element.tagName.toLowerCase();
    announce("click", { text: name });
    const row = rowName(element);
    element.scrollIntoView({ block: "center" });
    flash(element);
    // an input opens its list on focus (the language pickers), as the user's click does
    if (element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement ||
        (element instanceof HTMLButtonElement && element.closest("[data-mcp-row]"))) focusIn(element);
    element.click();
    await settle();
    return { text: `Clicked ${name}${row ? ` in ${row}` : ""}.` };
  },
  async type(args) {
    takeArgs("ui_type", args, ["ref", "text", "value", "submit"]);
    if (typeof args.value !== "string") throw bridgeError("missing", { command: "ui_type", field: "value" });
    const element = find(args);
    if (element.closest("[data-author-unlink]")) throw bridgeError("author_only");
    announce("type", { text: label(element) });
    element.scrollIntoView({ block: "center" });
    flash(element);
    focusIn(element);
    setValue(element, args.value);
    if (args.submit) element.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    focusOut(element);
    await settle();
    return { text: "Typed." };
  },
  async select(args) {
    takeArgs("ui_select", args, ["ref", "text", "value"]);
    if (typeof args.value !== "string") throw bridgeError("missing", { command: "ui_select", field: "value" });
    const element = find(args);
    if (!(element instanceof HTMLSelectElement)) throw bridgeError("not_list");
    const value = args.value;
    const options = publicOptions(element).map((option) => option.value);
    if (!options.includes(value)) throw bridgeError("no_option", { value, options: JSON.stringify(options) });
    announce("select", { text: label(element) });
    element.scrollIntoView({ block: "center" });
    flash(element);
    Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")?.set?.call(element, value);
    element.dispatchEvent(new Event("change", { bubbles: true }));
    await settle();
    return { text: `Selected ${value}.` };
  },
  async press_key(args) {
    takeArgs("ui_press_key", args, ["key"]);
    if (typeof args.key !== "string" || !args.key.trim()) throw bridgeError("missing", { command: "ui_press_key", field: "key" });
    const target = (document.activeElement as HTMLElement | null) ?? document.body;
    if (target.closest("[data-mcp-secret], [data-person-only]") || document.querySelector("[data-author-request]")) throw bridgeError("person_only");
    if (target.closest("[data-author-unlink]")) throw bridgeError("author_only");
    const combo = args.key;
    // Ctrl+K, Shift+Tab: modifiers before the key, joined by +
    const parts = combo.split("+").map((part) => part.trim()).filter(Boolean);
    const key = parts.length > 1 ? parts[parts.length - 1] : combo;
    const held = parts.slice(0, -1).map((part) => part.toLowerCase());
    const init = {
      key: key.length === 1 ? key.toLowerCase() : key,
      code: key === " " || key.toLowerCase() === "space" ? "Space" : key.length === 1 ? `Key${key.toUpperCase()}` : key,
      bubbles: true,
      cancelable: true,
      ctrlKey: held.includes("ctrl") || held.includes("control"),
      shiftKey: held.includes("shift"),
      altKey: held.includes("alt"),
      metaKey: held.includes("meta") || held.includes("cmd") || held.includes("win"),
    };
    if (init.key.toLowerCase() === "space") init.key = " ";
    target.dispatchEvent(new KeyboardEvent("keydown", init));
    target.dispatchEvent(new KeyboardEvent("keyup", init));
    await settle();
    return { text: `Pressed ${combo}.` };
  },
  async scroll(args) {
    takeArgs("ui_scroll", args, ["direction", "amount", "ref", "text"]);
    const amount = Number(args.amount ?? 600) * (args.direction === "up" ? -1 : 1);
    const element = args.ref || args.text ? find(args) : null;
    if (element) {
      element.scrollIntoView({ block: "center" });
      flash(element);
    } else {
      const root = openDialog() ?? document;
      (root.querySelector("[data-kb-scroll], [data-block-scroll]") ?? document.scrollingElement ?? document.body).scrollBy({ top: amount });
    }
    await settle();
    return { text: "Scrolled." };
  },
};

/** The commands every screen of the page answers itself. */
export const BUILT_IN_COMMANDS = Object.keys(builtIn);

/** Commands that only look: the user is not shown them as the agent's actions. */
const LOOKING = new Set(["read_page", "console", "editor_state", "player_state"]);

// ---------------------------------------------------------------- what changed behind the window

export const PROJECT_CHANGED = "speech:project-changed";
export const PROJECTS_CHANGED = "speech:projects-changed";
export const SETTINGS_CHANGED = "speech:settings-changed";
export const VOICES_CHANGED = "speech:voices-changed";
export const JOBS_CHANGED = "speech:jobs-changed";
export const JOURNAL_CHANGED = "speech:journal-changed";
export const ROLE_CHANGED = "speech:role-changed";

/** A notice of the studio: what changed, which project, its revision, who changed it, and a job's facts. */
export type ChangeNotice = { changed: string; pid?: string | null; rev?: number; by?: string; job?: boolean; job_id?: string; kind?: string; project_id?: string | null; deleted?: boolean };

/** Whether a change was made by this window itself. */
export const isMine = (notice: ChangeNotice): boolean => notice.by === `window:${WINDOW_ID}`;

/** Runs `handler` on every notice of `event` while the component is mounted, always with its latest closure. */
export function useChanged(event: string, handler: (notice: ChangeNotice) => void): void {
  const latest = useRef(handler);
  useLayoutEffect(() => {
    latest.current = handler;
  });
  useEffect(() => {
    const listener = (e: Event) => latest.current((e as CustomEvent<ChangeNotice>).detail);
    window.addEventListener(event, listener);
    return () => window.removeEventListener(event, listener);
  }, [event]);
}

const EVENTS: Record<string, string[]> = {
  project: [PROJECT_CHANGED],
  projects: [PROJECTS_CHANGED],
  settings: [SETTINGS_CHANGED],
  voices: [VOICES_CHANGED],
  jobs: [JOBS_CHANGED],
  journal: [JOURNAL_CHANGED],
  role: [ROLE_CHANGED],
};
const EVERYTHING = [PROJECT_CHANGED, PROJECTS_CHANGED, SETTINGS_CHANGED, VOICES_CHANGED, JOURNAL_CHANGED];

function changed(notice: ChangeNotice): void {
  if (notice.changed === "dictionary") {
    const { rev, by, pid } = notice;
    if (pid != null || typeof rev !== "string" || !/^[a-f0-9]{64}$/.test(rev)) return;
    window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "dictionary", rev, by } }));
    return;
  }
  if (notice.changed === "project") {
    const { changed, pid, by, rev, deleted, job, job_id } = notice;
    notice = { changed, pid, by, rev, deleted, job };
    if (job && typeof job_id === "string") notice.job_id = job_id;
  }
  // a job this window started is followed by the window itself; its own list and settings changes it already shows
  if (isMine(notice) && notice.changed !== "project") return;
  for (const name of EVENTS[notice.changed] ?? EVERYTHING) window.dispatchEvent(new CustomEvent(name, { detail: notice }));
}

// ---------------------------------------------------------------- the connection

let started = false;

export function startBridge(): void {
  if (started || typeof window === "undefined") return;
  document.addEventListener("copy", copyBaseText);
  if (typeof EventSource === "undefined") return;
  started = true;
  watchConsole();
  // the number the service gave this window, for the focus notices below
  let current: number | null = null;
  // an agent's command goes to the window the person turned to, not the one opened last
  const reportFocus = () => {
    if (current === null || document.visibilityState !== "visible" || !document.hasFocus()) return;
    void fetch(`${BASE}/mcp/window/focus`, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ window: current }) })
      .catch((problem) => console.error("[ERROR] the studio did not learn which window is in front:", problem));
  };
  window.addEventListener("focus", reportFocus);
  document.addEventListener("visibilitychange", reportFocus);
  const connect = (reconnecting: boolean) => {
    const events = new EventSource(`${BASE}/mcp/window`);
    let closed = false;
    // the service names this window first; a command for another window is not ours
    let ours: number | null = null;
    events.onmessage = async (message) => {
      if (closed) return;
      let data: ChangeNotice & { window?: number; id?: string; command?: string; args?: BridgeArgs };
      try {
        data = JSON.parse(message.data);
      } catch {
        console.error("[ERROR] invalid window message");
        return;
      }
      if (data.changed) {
        changed(data);
        return;
      }
      if (data.id === undefined) {
        if (typeof data.window !== "number" || !Number.isSafeInteger(data.window) || data.window < 0) return;
        const first = ours === null;
        ours = data.window;
        current = ours;
        streamWindow = ours;
        for (const listener of streamListeners) listener();
        reportFocus();
        // what changed while the stream was down is read now
        if (reconnecting && first) {
          resetProjectRevisions();
          changed({ changed: "everything" });
        }
        return;
      }
      if (ours === null || data.window !== ours || !data.command) return;
      const { id, command } = data;
      if (command === PRONUNCIATION_REVIEW) {
        if (streamWindow === ours && data.args && Object.keys(data.args).length === 0) handlers.get(command)?.({});
        return;
      }
      const handler = handlers.get(command) ?? (Object.hasOwn(builtIn, command) ? builtIn[command] : undefined);
      if (command === PERFORMANCE_REVIEW) {
        // Delivery and decisions go only over the native editor lease, never window/result.
        if (streamWindow === ours && handler && data.args) await handler(data.args);
        return;
      }
      let body: { id: string; result?: unknown; error?: string };
      if (!handler) {
        body = { id, error: bridgeError("no_screen", { command }).message };
      } else {
        if (!LOOKING.has(command) && !["click", "type", "select"].includes(command)) {
          const view = data.args?.view;
          announce(command, command === "navigate" && typeof view === "string" ? { view: publicText(view) } : {});
        }
        try {
          body = { id, result: publicCommandResult(command, await handler(data.args ?? {})) };
        } catch (problem) {
          body = { id, error: problem instanceof BridgeError ? problem.message : `${command} failed.` };
        }
      }
      await fetch(`${BASE}/mcp/window/result`, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) })
        .catch((problem) => console.error("[ERROR] the answer to the agent did not reach the studio:", problem));
    };
    // the service restarting closes the stream; the page subscribes again
    events.onerror = () => {
      if (closed) return;
      closed = true;
      current = null;
      events.close();
      streamWindow = undefined;
      for (const listener of streamListeners) listener();
      setTimeout(() => connect(true), 2000);
    };
  };
  connect(false);
}
