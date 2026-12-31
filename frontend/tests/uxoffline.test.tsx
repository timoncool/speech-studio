import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import App from "../src/App";
import { useStore } from "../src/store";
import { mount, unmountAll } from "./support/mounted";

const api = vi.hoisted(() => ({
  setupReadiness: vi.fn(),
  capabilities: vi.fn(),
  serverReachable: vi.fn(),
}));
vi.mock("../src/lib/api", () => ({ api, SELECTION_CHANGED: "selection" }));
vi.mock("../src/lib/mcpBridge", () => ({ SETTINGS_CHANGED: "settings" }));
vi.mock("react-i18next", () => {
  const t = (key: string) => key;
  return { useTranslation: () => ({ t, i18n: { language: "en" } }) };
});
vi.mock("../src/lib/studioHub", () => ({ useHubState: () => null }));
vi.mock("../src/lib/livePlayback", () => ({
  useAloudPlayback: vi.fn(), onLiveEvents: () => () => {}, aloudPlayback: () => null,
}));
vi.mock("../src/lib/talkFeed", () => ({ serveTalkFeed: vi.fn() }));
vi.mock("../src/components/HubBars", () => ({ HubBars: () => null }));
vi.mock("../src/components/HubPopup", () => ({ default: () => null }));
vi.mock("../src/components/ResourceMonitor", () => ({ default: () => null }));
vi.mock("../src/components/BridgeHost", () => ({ default: () => null }));
vi.mock("../src/components/CloudConsentHost", () => ({ default: () => null }));
vi.mock("../src/components/shell/TopBar", () => ({ default: () => null }));
vi.mock("../src/components/shell/Hotkeys", () => ({ default: () => null }));
vi.mock("../src/components/setup/FirstRun", () => ({ default: () => <form /> }));
vi.mock("../src/components/listening/ListeningPage", () => ({ default: () => null }));
vi.mock("../src/components/talk/TalkPage", () => ({ default: () => null }));
vi.mock("../src/components/speech/SpeechPage", () => ({ default: () => <textarea /> }));

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.useFakeTimers();
  useStore.setState({ stage: "boot", mode: "speech" });
  api.setupReadiness.mockResolvedValue({ ready: true });
  api.capabilities.mockResolvedValue({ device: "CPU", asr_label: "test" });
  api.serverReachable.mockResolvedValue(false);
});

afterEach(async () => {
  await unmountAll();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.resetAllMocks();
});

it.each([true, false])("waits calmly and repeats initialization after startup (ready=%s)", async (ready) => {
  api.setupReadiness.mockRejectedValueOnce(new TypeError()).mockResolvedValueOnce({ ready });
  const { container } = await mount(<App />);
  expect(container.querySelector('[role="status"]')?.textContent).toBe("uxoffline.starting");
  expect(container.querySelector('[role="alert"]')).toBeNull();
  const details = container.querySelector("details")!;
  expect(details.open).toBe(false);
  details.querySelector("summary")!.click();
  expect(details.open).toBe(true);
  await act(() => vi.advanceTimersByTimeAsync(2000));
  expect(api.serverReachable).toHaveBeenCalledTimes(1);
  expect(api.setupReadiness).toHaveBeenCalledTimes(1);
  api.serverReachable.mockResolvedValueOnce(true);
  await act(() => vi.advanceTimersByTimeAsync(2000));
  expect(api.setupReadiness).toHaveBeenCalledTimes(2);
  expect(container.querySelector(ready ? "textarea" : "form")).not.toBeNull();
  await act(() => vi.advanceTimersByTimeAsync(4000));
  expect(api.serverReachable).toHaveBeenCalledTimes(2);
});

it("keeps the working draft and serializes clicks and automatic retries until recovery", async () => {
  const { container } = await mount(<App />);
  const draft = container.querySelector("textarea")!;
  draft.value = "draft";
  api.capabilities.mockRejectedValueOnce(new TypeError());
  await act(async () => { window.dispatchEvent(new Event("settings")); });
  expect(container.querySelector('[role="status"]')?.textContent).toBe("uxoffline.lost");
  let resolve!: (reachable: boolean) => void;
  api.serverReachable.mockReturnValueOnce(new Promise<boolean>(done => { resolve = done; }));
  const retry = container.querySelector("button")!;
  expect(retry.textContent).toBe("offline.retry");
  act(() => { retry.click(); retry.click(); });
  expect(retry.disabled).toBe(true);
  await act(() => vi.advanceTimersByTimeAsync(4000));
  expect(api.serverReachable).toHaveBeenCalledTimes(1);
  await act(async () => resolve(true));
  expect(container.querySelector("button")).toBeNull();
  expect(container.querySelector("textarea")).toBe(draft);
  expect(draft.value).toBe("draft");
  expect(api.setupReadiness).toHaveBeenCalledTimes(1);
  expect(api.capabilities).toHaveBeenCalledTimes(3);
  expect(container.querySelector("footer")?.textContent).toContain("CPU");
});

it("ignores a late successful check and stops polling after unmount", async () => {
  api.setupReadiness.mockRejectedValueOnce(new TypeError());
  let resolve!: (reachable: boolean) => void;
  api.serverReachable.mockReturnValueOnce(new Promise<boolean>(done => { resolve = done; }));
  const { unmount } = await mount(<App />);
  await act(() => vi.advanceTimersByTimeAsync(2000));
  await unmount();
  await act(async () => resolve(true));
  await vi.advanceTimersByTimeAsync(6000);
  expect(api.serverReachable).toHaveBeenCalledTimes(1);
  expect(useStore.getState().stage).toBe("offline");
  expect(api.setupReadiness).toHaveBeenCalledTimes(1);
});
