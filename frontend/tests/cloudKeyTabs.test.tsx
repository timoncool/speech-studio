import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount, unmountAll } from "./support/mounted";

vi.stubGlobal("fetch", vi.fn(async () => Response.json({})));
vi.stubGlobal("__APP_VERSION__", "0.0.0");
const { default: i18n } = await import("../src/lib/i18n");
const { default: SettingsModal } = await import("../src/components/settings/SettingsModal");
const { default: ModelsSection } = await import("../src/components/setup/ModelsSection");
await i18n.changeLanguage("ru");

const empty = { configured: false, source: null, environment_variable: "TEST_KEY" };
const saved = { ...empty, configured: true, source: "local_store" };
const env = { ...saved, source: "environment" };
const paths = ["/engine/openrouter/settings", "/engine/google/settings", "/cloud/keys/fal", "/cloud/keys/runware"];
const calls: string[] = [];
const checks: { path: string; method: string; body: unknown }[] = [];
let respond: (path: string, method: string) => Promise<Response> | undefined;
let limit: number;
let configured: boolean;

beforeEach(() => {
  calls.length = 0;
  checks.length = 0;
  limit = 3;
  configured = false;
  respond = () => undefined;
  vi.stubGlobal("fetch", vi.fn(async (url: string, init?: RequestInit) => {
    const path = new URL(url, location.href).pathname;
    const method = init?.method ?? "GET";
    calls.push(`${method} ${path}`);
    if (path.endsWith("/check")) checks.push({ path, method, body: JSON.parse(String(init?.body)) });
    const custom = respond(path, method);
    if (custom) return custom;
    if (path === "/engine/huggingface/settings") return Response.json({ ...empty, mirror_active: true, mirror_allowed: false });
    if (path === "/setup/status") return Response.json({ components: [], ready: true, active: null, updates: [], gpu: { cards: [] } });
    if (path === "/setup/catalogue") return Response.json({ revision: 1, status: "current", can_rollback: false });
    if (path === "/engine/capabilities") return Response.json({ selection: { or_key_set: configured } });
    if (path === "/engine/openrouter/catalog") return Response.json({ total: 8, counts: { llm: 2, vision: 2, asr: 2, tts: 2 }, refreshed_at: 1 });
    if (path === "/cloud/keys") return Response.json({ fal: empty, runware: empty });
    if (path === "/cloud/spend") return Response.json({ total: 12, today: 4, unpriced: 2,
      providers: [{ key: "fal", runs: 7, usd: 12 }], daily_limit_usd: limit });
    if (path === "/engine/select") {
      const { key, value } = JSON.parse(String(init?.body));
      if (key === "cloud_daily_limit_usd") limit = Number(value);
      return Response.json({ [key]: value });
    }
    if (paths.includes(path)) {
      if (method === "GET") return Response.json(empty);
      if (path === paths[0]) configured = method === "PUT";
      if (method === "DELETE") return Response.json(empty);
      return Response.json(path.startsWith("/cloud/") ? { state: saved, balance: 5.25 } : saved);
    }
    throw new Error(path);
  }));
});

afterEach(async () => {
  await unmountAll();
  vi.unstubAllGlobals();
});

const modal = (request = 1) => <SettingsModal target="cloud:key" request={request} onClose={() => undefined}
  panes={{ models: null, network: null, cloud: keyRequest => <ModelsSection part="cloud" keyRequest={keyRequest} /> }} />;
const tabs = () => Array.from(document.querySelectorAll<HTMLButtonElement>('[role="tab"]'));
const panel = () => document.querySelector<HTMLElement>('[role="tabpanel"]')!;
const field = () => panel().querySelector("input")!;
const buttons = () => Array.from(panel().querySelectorAll("button"));
const click = async (element: HTMLElement) => act(async () => { element.click(); });
const press = async (element: HTMLElement, key: string) => act(async () => {
  element.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key }));
});
const type = async (input: HTMLInputElement, value: string) => act(async () => {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
  input.dispatchEvent(new Event("input", { bubbles: true }));
});

it("keeps a single masked editor, roves focus, restores drafts and honors repeated deep links", async () => {
  const view = await mount(modal());
  expect(tabs().map(tab => tab.textContent)).toEqual(["OpenRouter", "Google Gemini", "fal.ai", "Runware"]);
  expect(checks).toEqual([]);
  expect(document.querySelectorAll('[role="tab"] svg')).toHaveLength(0);
  expect(document.querySelectorAll('[role="tabpanel"]')).toHaveLength(1);
  expect(document.activeElement).toBe(field());
  const reads = calls.slice();
  await type(field(), "synthetic-draft");
  await click(buttons()[0]);
  expect(field().type).toBe("text");
  expect(field().hasAttribute("data-mcp-secret")).toBe(true);
  expect(field().autocomplete).toBe("off");
  for (const [key, index] of [["ArrowLeft", 3], ["ArrowRight", 0], ["End", 3], ["Home", 0], ["ArrowRight", 1]] as const) {
    await press(tabs().find(tab => tab.tabIndex === 0)!, key);
    expect(document.activeElement).toBe(tabs()[index]);
    expect(tabs().filter(tab => tab.tabIndex === 0)).toHaveLength(1);
    expect(tabs()[index].getAttribute("aria-selected")).toBe("true");
    expect(tabs()[index].getAttribute("aria-controls")).toBe(panel().id);
    expect(document.querySelectorAll("input[data-mcp-secret]")).toHaveLength(1);
    expect(field().type).toBe("password");
    expect(field().value).toBe(index === 0 ? "synthetic-draft" : "");
  }
  await view.rerender(modal(2));
  expect(tabs()[0].getAttribute("aria-selected")).toBe("true");
  expect(document.activeElement).toBe(field());
  expect(field().value).toBe("synthetic-draft");
  expect(field().type).toBe("password");
  expect(calls).toEqual(reads);
  await type(field(), "synthetic-second");
  await view.unmount();
  await mount(modal());
  expect(field().value).toBe("");
});

it.each(paths)("verifies, saves and removes only at %s", async path => {
  await mount(modal());
  const index = paths.indexOf(path);
  await click(tabs()[index]);
  await type(field(), "   ");
  await press(field(), "Enter");
  expect(buttons()[1].disabled).toBe(true);
  await type(field(), " synthetic-key ");
  if (index % 2) await click(buttons()[1]);
  else await press(field(), "Enter");
  expect(tabs()[index].title).toBe("Проверен");
  expect(document.querySelectorAll('[role="tab"] svg')).toHaveLength(1);
  expect(tabs()[index].firstChild?.textContent).toBe(tabs()[index].textContent);
  expect(tabs()[index].lastElementChild?.matches("svg.lucide-check")).toBe(true);
  expect(field().value).toBe("");
  if (index >= 2) expect(panel().textContent).toContain("5,25");
  if (!index) {
    expect(calls).toContain("GET /engine/openrouter/catalog");
    const threads = panel().querySelector("select")!;
    await act(async () => {
      threads.value = "8";
      threads.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(calls).toContain("POST /engine/select");
    await click(tabs()[2]);
    await click(tabs()[0]);
    expect(calls.filter(call => call.endsWith("/catalog"))).toHaveLength(1);
  }
  await click(buttons()[2]);
  expect(tabs()[index].title).toBe("Нет ключа");
  expect(document.querySelectorAll('[role="tab"] svg')).toHaveLength(0);
  expect(calls.filter(call => /^(PUT|DELETE) /.test(call))).toEqual([`PUT ${path}`, `DELETE ${path}`]);
  expect(checks).toEqual([]);
  expect(panel().querySelector("select")).toBeNull();
});

it("distinguishes unknown, saved, environment and failed states without checking on switch", async () => {
  let resolve!: (response: Response) => void;
  respond = path => {
    if (path === paths[0]) return new Promise(done => { resolve = done; });
    if (path === paths[1]) return Promise.resolve(Response.error());
    if (path === "/cloud/keys") return Promise.resolve(Response.json({ fal: saved, runware: env }));
    if (path.endsWith("/check")) return Promise.resolve(Response.json({ status: "unknown" }));
  };
  await mount(modal());
  expect(tabs().map(tab => tab.title)).toEqual(["Статус неизвестен", "Ошибка", "Ключ сохранён", "Из окружения"]);
  expect(document.querySelectorAll('[role="tab"] svg')).toHaveLength(0);
  await act(async () => resolve(Response.json(env)));
  for (const index of [0, 3]) {
    await click(tabs()[index]);
    expect(field().disabled).toBe(true);
    expect(buttons()).toHaveLength(2);
    expect(buttons()[1].disabled).toBe(true);
  }
  expect(checks.map(check => check.path).sort()).toEqual(["/cloud/keys/fal/check", "/cloud/keys/openrouter/check", "/cloud/keys/runware/check"]);
  expect(calls.filter(call => !call.startsWith("GET "))).toHaveLength(3);
});

it("checks only installed credentials once, including environment keys, and marks only confirmed results", async () => {
  respond = path => {
    if (path === paths[0]) return Promise.resolve(Response.json(saved));
    if (path === paths[1]) return Promise.resolve(Response.json(env));
    if (path === "/cloud/keys") return Promise.resolve(Response.json({ fal: saved, runware: saved }));
    if (path === "/cloud/keys/openrouter/check") return Promise.resolve(Response.json({ status: "valid" }));
    if (path === "/cloud/keys/google/check") return Promise.resolve(Response.json({ status: "rejected" }));
    if (path === "/cloud/keys/fal/check") return Promise.resolve(Response.json({ status: "missing" }));
    if (path === "/cloud/keys/runware/check") return Promise.reject(new Error("offline"));
  };
  const view = await mount(modal());
  expect(tabs()[0].querySelector("svg.lucide-check")).not.toBeNull();
  expect(tabs()[1].firstChild?.textContent).toBe("Google Gemini");
  expect(tabs()[1].lastElementChild?.matches("svg.lucide-triangle-alert")).toBe(true);
  expect(document.querySelectorAll('[role="tab"] svg')).toHaveLength(2);
  await click(tabs()[1]);
  expect(field().disabled).toBe(true);
  expect(panel().textContent).toContain(i18n.t("cloudTabs.revoked"));
  await click(tabs()[2]);
  await click(tabs()[3]);
  expect(panel().textContent).not.toContain(i18n.t("cloudTabs.revoked"));
  await view.rerender(modal(2));
  expect(checks).toHaveLength(4);
  for (const id of ["openrouter", "google", "fal", "runware"]) {
    expect(checks).toContainEqual({ path: `/cloud/keys/${id}/check`, method: "POST", body: {} });
  }
});

it.each(["key_rejected", "key_refused", "verify_failed", "key_check_failed"])("keeps the working key and balance after %s on replacement", async code => {
  await mount(modal());
  await click(tabs()[2]);
  await type(field(), "synthetic-valid");
  await press(field(), "Enter");
  respond = (_, method) => method === "PUT"
    ? Promise.resolve(Response.json({ error: code, detail: "synthetic-invalid" }, { status: 400 })) : undefined;
  await type(field(), "synthetic-invalid");
  await press(field(), "Enter");
  expect(tabs()[2].querySelector("svg.lucide-check")).not.toBeNull();
  expect(tabs()[2].title).toBe("Проверен");
  expect(panel().textContent).toContain("5,25");
  expect(panel().querySelector('[role="alert"]')?.textContent).toBe(
    i18n.t(code === "key_rejected" || code === "key_refused" ? "cloudTabs.rejected" : "cloudTabs.verifyError"));
  expect(buttons()[2].disabled).toBe(false);
  expect(checks).toEqual([]);
});

it.each(["replace", "delete"])("ignores stale checks after %s without blocking the editor", async action => {
  let resolve!: (response: Response) => void;
  respond = (path, method) => {
    if (path === paths[0] && method === "GET") return Promise.resolve(Response.json(saved));
    if (path === "/cloud/keys/openrouter/check") return new Promise(done => { resolve = done; });
  };
  await mount(modal());
  expect(field().disabled).toBe(false);
  if (action === "delete") await click(buttons()[2]);
  else {
    await type(field(), "synthetic-replacement");
    await press(field(), "Enter");
  }
  await act(async () => resolve(Response.json({ status: action === "delete" ? "valid" : "rejected" })));
  expect(tabs()[0].title).toBe(action === "delete" ? "Нет ключа" : "Проверен");
  expect(tabs()[0].querySelectorAll("svg")).toHaveLength(action === "delete" ? 0 : 1);
  expect(checks).toHaveLength(1);
});

it("locks the editor and clears revealed text when an environment key takes precedence during save", async () => {
  respond = (_, method) => method === "PUT"
    ? Promise.resolve(Response.json({ error: "environment_key", detail: "synthetic-value" }, { status: 409 }))
    : undefined;
  await mount(modal());
  await type(field(), "synthetic-value");
  await click(buttons()[0]);
  await press(field(), "Enter");
  expect(tabs()[0].title).toBe("Из окружения");
  expect(field().disabled).toBe(true);
  expect(field().type).toBe("password");
  expect(field().value).toBe("");
  expect(panel().textContent).not.toContain("synthetic-value");
  expect(buttons()).toHaveLength(2);
});

it("isolates late errors and prevents duplicate verification or disclosure of server diagnostics", async () => {
  let resolve!: (response: Response) => void;
  respond = (_, method) => method === "PUT" ? new Promise(done => { resolve = done; }) : undefined;
  await mount(modal());
  await type(field(), "synthetic-invalid");
  await press(field(), "Enter");
  await press(field(), "Enter");
  expect(calls.filter(call => call.startsWith("PUT "))).toHaveLength(1);
  expect(tabs()[0].title).toBe("Проверка…");
  expect(document.querySelectorAll('[role="tab"] svg')).toHaveLength(0);
  await click(tabs()[1]);
  await type(field(), "synthetic-google");
  await act(async () => resolve(Response.json({ error: "key_rejected", detail: "synthetic-invalid" }, { status: 400 })));
  expect(field().value).toBe("synthetic-google");
  expect(document.querySelectorAll('[role="tab"] svg')).toHaveLength(0);
  expect(tabs()[0].title).toBe("Нет ключа");
  expect(panel().querySelector('[role="alert"]')).toBeNull();
  await click(tabs()[0]);
  expect(panel().querySelector('[role="alert"]')?.textContent).toBe(i18n.t("cloudTabs.rejected"));
  expect(document.body.textContent).not.toContain("synthetic-invalid");
});

it("keeps spending and the edited limit across switches, saves on blur and reports failures", async () => {
  const { container } = await mount(modal());
  const input = container.querySelector<HTMLInputElement>('input[type="number"]')!;
  expect(panel().contains(input)).toBe(false);
  expect(container.textContent).toContain("12,00");
  expect(container.textContent).toContain("4,00");
  expect(container.textContent).toContain(i18n.t("cloud2.runs", { n: 7 }));
  expect(container.textContent).toContain(i18n.t("cloud2.spendUnpriced", { n: 2 }));
  expect(container.querySelector(`[aria-label="${i18n.t("cloud2.limitHint")}"]`)).not.toBeNull();
  await type(input, "6");
  await click(tabs()[2]);
  expect(container.querySelector('input[type="number"]')).toBe(input);
  expect(input.value).toBe("6");
  await act(async () => { input.focus(); input.blur(); });
  expect(limit).toBe(6);
  await type(input, "");
  await act(async () => { input.focus(); input.blur(); });
  expect(limit).toBe(0);
  respond = path => path === "/engine/select" ? Promise.resolve(Response.error()) : undefined;
  await type(input, "9");
  await act(async () => { input.focus(); input.blur(); });
  expect(container.textContent).toContain(i18n.t("cloudTabs.spendError"));
  expect(input.value).toBe("9");
});

it("exposes all five independent key editors during setup without checking stored keys or loading spending", async () => {
  const {default: CloudKeyTabs} = await import("../src/components/cloud/CloudKeyTabs");
  const {container} = await mount(<CloudKeyTabs keysOnly onSaved={() => {}}/>);
  const tabs = [...container.querySelectorAll<HTMLButtonElement>('[role="tab"]')];
  expect(tabs).toHaveLength(4);
  for (const tab of tabs) {
    await act(async () => tab.click());
    expect(container.querySelectorAll('input[type="password"]')).toHaveLength(1);
    expect(container.querySelector("h3")?.parentElement?.querySelector("svg")).not.toBeNull();
  }
  expect(checks).toHaveLength(0);
  expect(calls.join(" ")).not.toContain("/cloud/spend");
});

it("keeps mirror authorization independent of the selected source and never posts a token with consent", async () => {
  const { HuggingFaceToken } = await import("../src/components/cloud/CloudKeyTabs");
  const path = "/engine/huggingface/settings";
  respond = (url, method) => url === path ? Promise.resolve(Response.json({
    ...saved, mirror_active: true, mirror_allowed: method === "PUT",
  })) : undefined;
  const {api}=await import("../src/lib/api");
  expect((await api.hfMirror()).hf_mirror).toBe("mirror");
  const {container}=await mount(<HuggingFaceToken mirror="mirror" />);
  const token=container.querySelector<HTMLInputElement>('input[type="password"]')!;
  expect(token.placeholder).toBe(i18n.t("cloudTabs.hfToken"));
  expect(token.getAttribute("aria-label")).toBe(token.placeholder);
  const toggles = container.querySelectorAll<HTMLInputElement>('input[type="checkbox"]');
  expect(toggles).toHaveLength(1);
  expect(toggles[0].checked).toBe(false);
  await act(async () => toggles[0].click());
  expect(toggles[0].checked).toBe(true);
  expect(calls.filter(call => call.startsWith("PUT"))).toEqual(["PUT " + path]);
  const last = vi.mocked(fetch).mock.calls.at(-1)!;
  expect(JSON.parse(String(last[1]?.body))).toEqual({ mirror_allowed: true });
});
