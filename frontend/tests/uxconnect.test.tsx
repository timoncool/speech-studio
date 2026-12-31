import { act, createElement } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type {} from "../src/i18next";
import type {} from "../src/locales/additions/uxconnect";
import type {} from "../src/locales/additions/mcpProfiles";
import { mount, unmountAll } from "./support/mounted";

const origin = "http://127.0.0.1:49328";
vi.stubEnv("VITE_API", origin);
vi.stubGlobal("fetch", vi.fn(async () => Response.json({})));
const { default: AgentPanel } = await import("../src/components/AgentPanel");
const { default: ApiSection } = await import("../src/components/settings/ApiSection");
const { default: i18n } = await import("../src/lib/i18n");
vi.unstubAllGlobals();
vi.unstubAllEnvs();
const t = i18n.getFixedT("en");
const write = vi.fn<(text: string) => Promise<void>>();

beforeEach(() => {
  write.mockReset().mockResolvedValue(undefined);
  vi.spyOn(navigator.clipboard, "writeText").mockImplementation(write);
  vi.stubGlobal("fetch", vi.fn(async (url: string) => {
    switch (url.slice(origin.length)) {
      case "/mcp/status":
        return Response.json({ agent_connected: false, agent_last_call: null, agent_calls: 0, agent_seconds_ago: null, window_open: true });
      case "/mcp/profiles":
        return Response.json({
          revision: "r1", default: "full", available: ["studio_read"],
          profiles: ["full", "live"].map(id => ({
            id, base: null, tools: ["studio_read"], instructions: "", instruction_bytes: 0, schema_bytes: 100,
          })),
        });
      case "/engine/capabilities":
        return Response.json({ selection: { assistant: "agent" } });
      case "/openai/settings":
        return Response.json({ key: { configured: false, source: null }, speech_models: [], transcribe_models: [] });
      case "/openai/log":
        return Response.json({ requests: [] });
      default:
        throw new Error(url);
    }
  }));
});

afterEach(async () => {
  await unmountAll();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("shows an available service without an agent and copies only the selected MCP configuration", async () => {
  const { container } = await mount(createElement(AgentPanel));
  expect(container.textContent).toContain(t("uxconnect.service"));
  expect(container.textContent).toContain(t("uxconnect.disconnected"));
  expect(container.textContent).not.toContain(t("uxconnect.connected"));
  expect(container.querySelector("details")!.open).toBe(false);
  expect(container.textContent).not.toContain(origin + "/v1");
  const first = () => container.querySelector("button")!;
  const config = (url: string) => ({ mcpServers: { "speech-studio": { type: "http", url } } });
  await act(async () => first().click());
  expect(JSON.parse(write.mock.calls[0][0])).toEqual(config(origin + "/mcp"));
  const profile = container.querySelector("select")!;
  await act(async () => {
    profile.value = "live";
    profile.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(first().textContent).toBe(t("agent.copy"));
  await act(async () => first().click());
  const address = origin + "/mcp?profile=live";
  expect(JSON.parse(write.mock.calls[1][0])).toEqual(config(address));
  const copyAddress = [...container.querySelectorAll("button")].find(button =>
    button.getAttribute("aria-label") === t("mcpProfiles.copy", { label: t("agent.address") }));
  await act(async () => copyAddress!.click());
  expect(write).toHaveBeenLastCalledWith(address);
});

it("offers the HTTP base address first, without MCP configuration", async () => {
  const { container } = await mount(createElement(ApiSection));
  expect(container.textContent).not.toContain(origin + "/mcp");
  expect(container.querySelector("details")!.open).toBe(false);
  await act(async () => container.querySelector("button")!.click());
  expect(write.mock.calls).toEqual([[origin + "/v1"]]);
});

it.each([AgentPanel, ApiSection])("waits for clipboard permission and surfaces a refused repeat copy in %s", async Panel => {
  const { container } = await mount(createElement(Panel));
  const button = container.querySelector("button")!;
  let allow!: () => void;
  write.mockReturnValueOnce(new Promise<void>(resolve => { allow = resolve; }));
  await act(async () => button.click());
  expect(button.textContent).toBe(t("agent.copy"));
  expect(button.disabled).toBe(true);
  await act(async () => allow());
  expect(button.textContent).toBe(t("agent.copied"));
  write.mockRejectedValueOnce(new DOMException("Denied", "NotAllowedError"));
  await act(async () => button.click());
  expect(button.textContent).toBe(t("agent.copy"));
  expect(container.querySelector('[role="alert"]')?.textContent).toBe(t("mcpProfiles.clipboard"));
});
