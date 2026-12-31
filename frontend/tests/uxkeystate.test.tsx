import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount, unmountAll } from "./support/mounted";

vi.stubGlobal("fetch", vi.fn(async () => Response.json({})));
const { default: i18n } = await import("../src/lib/i18n");
const { default: CloudKeyTabs } = await import("../src/components/cloud/CloudKeyTabs");
await i18n.changeLanguage("ru");

const empty = { configured: false, source: null, environment_variable: "TEST_KEY" };
const saved = { ...empty, configured: true, source: "local_store" };
const ui = <CloudKeyTabs onSaved={vi.fn()}>{null}</CloudKeyTabs>;
const tab = (index: number) => document.querySelectorAll<HTMLButtonElement>('[role="tab"]')[index];
const field = () => document.querySelector<HTMLInputElement>("input[data-mcp-secret]")!;
const click = async (button: HTMLButtonElement) => act(async () => { button.click(); });
const button = (index: number) => document.querySelectorAll<HTMLButtonElement>('[role="tabpanel"] button')[index];
const type = async (value: string) => act(async () => {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field(), value);
  field().dispatchEvent(new Event("input", { bubbles: true }));
});
let finish: (response: Response) => void;
const writes: string[] = [];

beforeEach(() => {
  writes.length = 0;
  vi.stubGlobal("fetch", vi.fn(async (url: string, init?: RequestInit) => {
    const path = new URL(url, location.href).pathname;
    if (init?.method === "PUT" || init?.method === "DELETE") {
      writes.push(`${init.method} ${path}`);
      return new Promise<Response>(resolve => { finish = resolve; });
    }
    switch (path) {
      case "/engine/openrouter/settings":
      case "/engine/google/settings": return Response.json(saved);
      case "/cloud/keys": return Response.json({ fal: saved, runware: empty });
      case "/cloud/keys/openrouter/check": return Response.json({ status: "valid" });
      case "/cloud/keys/google/check": throw new DOMException("timeout", "TimeoutError");
      case "/cloud/keys/fal/check": return Response.json({ status: "rejected" });
      case "/cloud/spend": return Response.json({ total: 0, today: 0, providers: [], daily_limit_usd: 0 });
      default: throw new Error(path);
    }
  }));
});

afterEach(async () => {
  await unmountAll();
  vi.unstubAllGlobals();
});

it("labels confirmed results only and keeps a timeout distinct from rejected and empty", async () => {
  await mount(ui);
  const statuses = ["verified", "saved", "revoked", "empty"] as const;
  for (const [index, status] of statuses.entries()) {
    expect(tab(index).getAttribute("aria-label")).toContain(i18n.t(`cloudTabs.${status}`));
  }
  expect(tab(0).lastElementChild?.matches("svg.lucide-check")).toBe(true);
  expect(tab(2).lastElementChild?.matches("svg.lucide-triangle-alert")).toBe(true);
  expect(tab(1).querySelector("svg")).toBeNull();
  expect(tab(3).querySelector("svg")).toBeNull();
});

it("restores separate masked drafts after a late rejected replacement and discards them on close", async () => {
  const view = await mount(ui);
  await type("synthetic-invalid");
  await click(button(1));
  expect(tab(0).getAttribute("aria-label")).toContain(i18n.t("cloudTabs.verified"));
  await click(tab(1));
  expect(field().value).toBe("");
  await type("synthetic-google");
  await click(button(0));
  expect(field().type).toBe("text");
  await act(async () => finish(Response.json({ error: "key_rejected", detail: "synthetic-invalid" }, { status: 400 })));
  expect(field().value).toBe("synthetic-google");
  expect(document.querySelector('[role="alert"]')).toBeNull();
  await click(tab(0));
  expect(field().type).toBe("password");
  expect(field().value).toBe("synthetic-invalid");
  expect(document.body.textContent).not.toContain("synthetic-invalid");
  expect(document.querySelector('[role="alert"]')?.textContent).toBe(i18n.t("cloudTabs.rejected"));
  expect(tab(0).querySelector(".lucide-check")).not.toBeNull();
  await type("synthetic-correction");
  expect(document.querySelector('[role="alert"]')).toBeNull();
  await click(tab(1));
  expect(field().type).toBe("password");
  expect(field().value).toBe("synthetic-google");
  expect(writes).toEqual(["PUT /engine/openrouter/settings"]);
  await view.unmount();
  await mount(ui);
  expect(field().value).toBe("");
  await click(tab(1));
  expect(field().value).toBe("");
});

it.each(["PUT", "DELETE"])("clears only the originating draft after a late successful %s", async method => {
  await mount(ui);
  await type("synthetic-router");
  await click(button(method === "PUT" ? 1 : 2));
  await click(tab(3));
  await type("synthetic-runware");
  await act(async () => finish(Response.json(method === "PUT" ? saved : empty)));
  expect(field().value).toBe("synthetic-runware");
  await click(tab(0));
  expect(field().value).toBe("");
  expect(tab(0).title).toBe(i18n.t(method === "PUT" ? "cloudTabs.verified" : "cloudTabs.empty"));
  expect(tab(0).querySelectorAll("svg")).toHaveLength(method === "PUT" ? 1 : 0);
  expect(writes).toEqual([`${method} /engine/openrouter/settings`]);
});
