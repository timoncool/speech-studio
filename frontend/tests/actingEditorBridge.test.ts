import { mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, posix, relative, resolve } from "node:path";
import { afterEach, expect, it, vi } from "vitest";
import { useStore } from "../src/store";
import * as editor from "../src/acting-editor";

vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key } }));

const allowedExports = [
  "canRestartActing", "connectActing", "connectDuplex", "duplexReady",
  "onDuplexDeparture", "onSpeechDeparture", "readActing",
  "restartActing", "saveActing", "speechReady", "transferReviewReady",
];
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
  const liveLeft = vi.fn();
  editor.onDuplexDeparture(liveLeft);
  editor.onSpeechDeparture(departed);
  const { setStage, setMode } = useStore.getState();
  expect(editor.speechReady()).toBe(false);
  setStage("ready");
  expect(editor.speechReady()).toBe(true);
  setMode("talk");
  expect(editor.duplexReady()).toBe(true);
  expect(editor.speechReady()).toBe(false);
  setMode("speech");
  expect(editor.duplexReady()).toBe(false);
  expect(liveLeft).toHaveBeenCalledTimes(1);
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
  expect(Object.keys(editor).sort()).toEqual(allowedExports);
  expect(() => editor.connectActing(api)).toThrow("Invalid acting connection");
  await expect(editor.restartActing(() => true)).rejects.toThrow("acting_unavailable");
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
  expect(invoke).not.toHaveBeenCalled();
});

it("authorizes only one clean restart in the original Speech session", async () => {
  vi.resetModules();
  const bridge = await import("../src/acting-editor");
  const { useStore: store } = await import("../src/store");
  store.setState({ stage: "ready", mode: "speech" });
  let finish!: (accepted: boolean) => void;
  const confirmation = new Promise<boolean>(resolve => { finish = resolve; });
  const restart = vi.fn(() => confirmation);
  const invoke = vi.fn();
  const api = { read: vi.fn(), save: vi.fn(), restart, invoke };
  bridge.connectActing(api);
  let clean = false;
  const check = () => clean;
  expect(bridge.canRestartActing()).toBe(false);
  await expect(bridge.restartActing(check)).rejects.toThrow("acting_unavailable");
  clean = true;
  store.setState({ mode: "talk" });
  await expect(bridge.restartActing(check)).rejects.toThrow("acting_unavailable");
  expect(restart).not.toHaveBeenCalled();
  store.setState({ mode: "speech" });
  const pending = bridge.restartActing(check);
  expect(bridge.canRestartActing()).toBe(true);
  await expect(bridge.restartActing(check)).rejects.toThrow("acting_unavailable");
  clean = false;
  expect(bridge.canRestartActing()).toBe(false);
  clean = true;
  expect(bridge.canRestartActing()).toBe(true);
  store.setState({ mode: "talk" });
  store.setState({ mode: "speech" });
  expect(bridge.canRestartActing()).toBe(false);
  finish(bridge.canRestartActing());
  await expect(pending).resolves.toBe(false);
  expect(restart.mock.calls).toEqual([[]]);
  expect(invoke).not.toHaveBeenCalled();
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

type Chunk = { fileName: string; moduleIds: string[] };

function sharedStore(chunks: Chunk[]) {
  const stores = chunks.flatMap(chunk => chunk.moduleIds
    .filter(id => resolve(id.split(/[?#]/)[0]) === resolve("src/store.ts"))
    .map(() => chunk.fileName));
  if (stores.length !== 1) throw new Error("Expected one store, found " + stores.length);
  return stores[0];
}

it("rejects missing and duplicated store modules regardless of chunk name", () => {
  const unrelated = { fileName: "assets/store-12345678.js", moduleIds: [resolve("src/other/store.ts")] };
  const shared = { fileName: "assets/shared-12345678.js", moduleIds: [resolve("src/store.ts")] };
  const duplicate = { fileName: "assets/other-12345678.js", moduleIds: [resolve("src/store.ts") + "?copy"] };
  expect(() => sharedStore([unrelated])).toThrow("found 0");
  expect(sharedStore([unrelated, shared])).toBe(shared.fileName);
  expect(() => sharedStore([shared, duplicate])).toThrow("found 2");
});

// Release runs tests before the build, so never rely on a pre-existing dist.
it("builds and checks the current desktop ESM and page", async ({ onTestFinished }) => {
  const { build } = await import("vite");
  const outDir = mkdtempSync(join(tmpdir(), "acting-editor-"));
  onTestFinished(() => rmSync(outDir, { recursive: true, force: true }));
  const chunks: Chunk[] = [];
  vi.stubEnv("NODE_ENV", "production");
  try {
    await build({
      mode: "production",
      logLevel: "error",
      build: { outDir },
      plugins: [{
        name: "inspect-acting-editor",
        generateBundle(_, bundle) {
          for (const item of Object.values(bundle)) {
            if (item.type !== "chunk") continue;
            chunks.push({ fileName: item.fileName, moduleIds: item.moduleIds });
            if (item.fileName === stableEntry) expect([...item.exports].sort()).toEqual(allowedExports);
          }
        },
      }],
    });
  } finally {
    vi.unstubAllEnvs();
  }
  const ts = await import("typescript");
  const html = readFileSync(join(outDir, "index.html"), "utf8");
  expect(html).toContain('rel="modulepreload" href="./assets/acting-editor.js"');
  expect(html).not.toContain('src="./assets/acting-editor.js"');
  const page = html.match(/<script\b[^>]*src="\.\/(assets\/index-[^"]+\.js)"/)?.[1];
  if (!page) throw new Error("Missing page entry");
  const graph = new Map<string, string[]>();
  const names: string[] = [];
  for (const file of readdirSync(outDir, { recursive: true, withFileTypes: true })) {
    if (!file.isFile()) continue;
    const path = join(file.parentPath, file.name);
    const asset = relative(outDir, path).replaceAll("\\", "/");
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
  expect(names.sort()).toEqual(allowedExports);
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
  const shared = sharedStore(chunks);
  expect(graph.get(page)).toContain(shared);
  expect(graph.get(stableEntry)).toContain(shared);
  const fromPage = reachable(graph, page);
  const fromBridge = reachable(graph, stableEntry);
  expect(fromPage.has(stableEntry)).toBe(false);
  expect(fromBridge.has(page)).toBe(false);
  expect(fromPage.has(shared) && fromBridge.has(shared)).toBe(true);
}, 30000);
