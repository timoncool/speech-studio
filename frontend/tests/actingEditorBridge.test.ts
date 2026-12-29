import { readdirSync, readFileSync } from "node:fs";
import { join, posix, relative } from "node:path";
import { afterEach, expect, it, vi } from "vitest";
import { useStore } from "../src/store";
import * as editor from "../src/acting-editor";

vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key } }));

const current = { m1: false, m2: false };
const snapshot = {
  supported: { m1: true, m2: false },
  current,
  pending: { ...current },
  restart_required: false,
};

afterEach(() => {
  useStore.setState({ stage: "boot", mode: "speech" });
  window.history.replaceState(null, "", "/");
});

it("tracks synchronous departures from the application's store and page", () => {
  const departed = vi.fn();
  editor.onSpeechDeparture(departed);
  const { setStage, setMode } = useStore.getState();
  expect(editor.speechReady()).toBe(false);
  setStage("ready");
  expect(editor.speechReady()).toBe(true);
  setMode("talk");
  setMode("speech");
  expect(departed).toHaveBeenCalledTimes(1);
  setStage("offline");
  setStage("setup");
  expect(departed).toHaveBeenCalledTimes(2);
  setStage("ready");
  setMode("listening");
  expect(editor.speechReady()).toBe(false);
  setMode("speech");
  window.dispatchEvent(new Event("pagehide"));
  expect(departed).toHaveBeenCalledTimes(4);
  expect(editor.speechReady()).toBe(false);
  window.dispatchEvent(new Event("pageshow"));
});

it("requires a connection, passes only flags and rejects results from a previous visit", async () => {
  const { setStage, setMode } = useStore.getState();
  setStage("ready");
  await expect(editor.readActing()).rejects.toThrow("unavailable");
  await expect(editor.saveActing(current)).rejects.toThrow("unavailable");
  const pending = { m1: true, m2: false };
  const saved = { ...snapshot, pending, restart_required: true };
  const read = vi.fn(async () => snapshot);
  const save = vi.fn(async () => saved);
  const invoke = vi.fn();
  const api = { read, save, invoke };
  editor.connectActing(api);
  expect(Object.keys(editor).sort()).toEqual([
    "connectActing", "onSpeechDeparture", "readActing", "saveActing", "speechReady",
  ]);
  const invalid = { ...pending, command: "invoke" };
  await expect(editor.saveActing(invalid)).rejects.toThrow("Invalid");
  expect(save).not.toHaveBeenCalled();
  expect(invoke).not.toHaveBeenCalled();
  await expect(editor.readActing()).resolves.toEqual(snapshot);
  await expect(editor.saveActing(pending)).resolves.toEqual(saved);
  expect(save).toHaveBeenCalledWith(pending);
  read.mockResolvedValueOnce({ ...snapshot, supported: JSON.parse("true") });
  await expect(editor.readActing()).rejects.toThrow("Invalid acting settings");
  read.mockResolvedValueOnce({ ...snapshot, pending: JSON.parse("null") });
  await expect(editor.readActing()).rejects.toThrow("Invalid acting settings");
  const lateRead = editor.readActing();
  const lateSave = editor.saveActing(current);
  setMode("talk");
  const denied = editor.saveActing(current);
  setMode("speech");
  await expect(denied).rejects.toThrow("unavailable");
  await expect(lateRead).rejects.toThrow("departed");
  await expect(lateSave).rejects.toThrow("departed");
  expect(save).toHaveBeenCalledTimes(2);
});

it.each(["uninterrupted", "live", "stage", "page"])(
  "delivers deferred read and save outcomes only to the original session: %s",
  async transition => {
    vi.resetModules();
    const bridge = await import("../src/acting-editor");
    const { useStore: store } = await import("../src/store");
    store.setState({ stage: "ready", mode: "speech" });
    const { setMode, setStage } = store.getState();
    let resolve!: (value: editor.ActingSnapshot) => void;
    let reject!: (error: Error) => void;
    const success = new Promise<editor.ActingSnapshot>(done => { resolve = done; });
    const failure = new Promise<editor.ActingSnapshot>((_, fail) => { reject = fail; });
    bridge.connectActing({
      read: vi.fn(() => failure).mockReturnValueOnce(success),
      save: vi.fn(() => failure).mockReturnValueOnce(success),
    });
    const successes = [bridge.readActing(), bridge.saveActing(current)];
    const failures = [bridge.readActing(), bridge.saveActing(current)];
    if (transition === "live") {
      setMode("talk");
      setMode("speech");
    } else if (transition === "stage") {
      setStage("offline");
      setStage("ready");
    } else if (transition === "page") {
      window.dispatchEvent(new Event("pagehide"));
      window.dispatchEvent(new Event("pageshow"));
    }
    const error = new Error("adapter failed");
    resolve(snapshot);
    reject(error);
    if (transition === "uninterrupted") {
      for (const result of successes) await expect(result).resolves.toEqual(snapshot);
      for (const result of failures) await expect(result).rejects.toBe(error);
    } else {
      for (const result of [...successes, ...failures]) await expect(result).rejects.toThrow("departed");
    }
  },
);

it("never enables the widget even with a ready Speech store", async () => {
  window.history.replaceState(null, "", "/?widget");
  vi.resetModules();
  const widget = await import("../src/acting-editor");
  const { useStore: widgetStore } = await import("../src/store");
  widgetStore.setState({ stage: "ready", mode: "speech" });
  expect(widget.speechReady()).toBe(false);
  expect(() => widget.connectActing({ read: vi.fn(), save: vi.fn() })).toThrow();
});

const stableEntry = "assets/acting-editor.js";

function reachable(graph: Map<string, string[]>, root: string) {
  const visited = new Set([root]);
  for (const file of visited) {
    const imports = graph.get(file);
    if (!imports) throw new Error(`Missing asset: ${file}`);
    for (const dependency of imports) visited.add(dependency);
  }
  return visited;
}

function unhashedFiles(graph: Map<string, string[]>) {
  const hashed = /^assets\/[^./][^/]*-[A-Za-z0-9_-]{8}\.(js|css|svg|png|jpg|webp|woff2|woff|wasm)$/;
  return [...graph.keys()].filter(file => !hashed.test(file)).sort();
}

function sharedStores(files: string[]) {
  return files.filter(file => /^assets\/store-[A-Za-z0-9_-]{8}\.js$/.test(file));
}

// Release runs tests before the build, so never rely on a pre-existing dist.
it("builds and checks the current desktop ESM and page", async () => {
  const { build } = await import("vite");
  vi.stubEnv("NODE_ENV", "production");
  try {
    await build({ mode: "production", logLevel: "error" });
  } finally {
    vi.unstubAllEnvs();
  }
  const ts = await import("typescript");
  const html = readFileSync("dist/index.html", "utf8");
  expect(html).toContain('rel="modulepreload" href="./assets/acting-editor.js"');
  expect(html).not.toContain('src="./assets/acting-editor.js"');
  const page = html.match(/<script\b[^>]*src="\.\/(assets\/index-[^"]+\.js)"/)?.[1];
  if (!page) throw new Error("Missing page entry");
  const graph = new Map<string, string[]>();
  const names: string[] = [];
  for (const file of readdirSync("dist", { recursive: true, withFileTypes: true })) {
    if (!file.isFile()) continue;
    const path = join(file.parentPath, file.name);
    const asset = relative("dist", path).replaceAll("\\", "/");
    const imports: string[] = [];
    graph.set(asset, imports);
    if (!asset.endsWith(".js")) continue;
    const code = readFileSync(path, "utf8");
    const module = ts.createSourceFile(asset, code, ts.ScriptTarget.Latest);
    function visit(node: import("typescript").Node) {
      const specifier = ts.isImportDeclaration(node) || ts.isExportDeclaration(node) ? node.moduleSpecifier
        : ts.isCallExpression(node) && node.expression.kind === ts.SyntaxKind.ImportKeyword ? node.arguments[0] : undefined;
      if (specifier && ts.isStringLiteralLike(specifier)) {
        imports.push(posix.join(posix.dirname(asset), specifier.text));
      }
      if (asset === stableEntry && ts.isExportDeclaration(node) && node.exportClause && ts.isNamedExports(node.exportClause)) {
        names.push(...node.exportClause.elements.map(element => element.name.text));
      }
      ts.forEachChild(node, visit);
    }
    visit(module);
  }
  expect(names.sort()).toEqual(Object.keys(editor).sort());
  const links = Array.from(html.matchAll(/(?:src|href)="\.\/([^"]+)"/g), match => match[1]);
  graph.set("index.html", links);
  expect(reachable(graph, "index.html")).toEqual(new Set(graph.keys()));
  expect(unhashedFiles(graph)).toEqual([stableEntry, "favicon.svg", "index.html"]);
  const missing = new Map(graph);
  missing.delete(stableEntry);
  expect(() => reachable(missing, "index.html")).toThrow("Missing asset: " + stableEntry);
  const unlinked = new Map(graph).set("index.html", links.filter(link => link !== stableEntry));
  expect(reachable(unlinked, "index.html").has(stableEntry)).toBe(false);
  const extra = new Map(graph).set("index.html", [...links, "assets/extra.css"]).set("assets/extra.css", []);
  expect(unhashedFiles(extra)).toEqual([stableEntry, "assets/extra.css", "favicon.svg", "index.html"]);
  const stores = sharedStores([...graph.keys()]);
  expect(stores).toHaveLength(1);
  const shared = stores[0];
  expect(sharedStores([...graph.keys(), "assets/store-12345678.js"])).toHaveLength(2);
  expect(graph.get(page)).toContain(shared);
  expect(graph.get(stableEntry)).toContain(shared);
  const fromPage = reachable(graph, page);
  const fromBridge = reachable(graph, stableEntry);
  expect(fromPage.has(stableEntry)).toBe(false);
  expect(fromBridge.has(page)).toBe(false);
  expect(fromPage.has(shared) && fromBridge.has(shared)).toBe(true);
}, 30000);
