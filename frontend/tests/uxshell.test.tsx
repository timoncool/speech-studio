// @vitest-environment happy-dom
import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { mount, unmountAll } from "./support/mounted";
import Hotkeys from "../src/components/shell/Hotkeys";
import TopBar from "../src/components/shell/TopBar";
import { setBinding } from "../src/lib/shortcuts";
import { setSimpleMode, simpleModeOn } from "../src/lib/simpleMode";
import { useStore, type Activity } from "../src/store";
import i18n from "../src/lib/i18n";

vi.mock("../src/components/settings/SettingsModal", () => ({ default: () => null }));
vi.mock("../src/components/setup/ModelsSection", () => ({ default: () => null }));
vi.mock("../src/components/setup/PresetsSection", () => ({ default: () => null }));
vi.mock("../src/components/voices/VoiceLibrary", () => ({ default: () => null }));
vi.mock("../src/components/AssistantPanel", () => ({ default: () => null }));
vi.mock("../src/components/AgentPanel", () => ({ default: () => null }));
vi.mock("../src/components/ProxySection", () => ({ default: () => null }));
vi.mock("../src/components/WhatsNew", () => ({ default: () => null, AboutNews: () => null }));
vi.mock("../src/components/shell/MicIndicator", () => ({ default: () => null }));
vi.mock("../src/components/shell/EngineTable", () => ({ default: () => null }));
vi.mock("../src/components/voices/CloneWalkthrough", () => ({ default: () => null }));

const initial = useStore.getState();
afterEach(async () => {
  await unmountAll();
  useStore.setState(initial);
  localStorage.clear();
});

async function press(key: string, options: KeyboardEventInit = {}) {
  await act(async () => {
    document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", {
      bubbles: true, cancelable: true, key, ...options,
    }));
  });
}

async function shell() {
  useStore.setState({ stage: "ready", mode: "speech", loadJournal: async () => {} });
  const view = (project: boolean) => <>
    <TopBar />
    <main data-mcp-page={project ? "Speech: Example" : undefined} />
    <Hotkeys />
  </>;
  const { container, rerender } = await mount(view(false));
  const origin = container.querySelector<HTMLButtonElement>('[role="tab"]')!;
  origin.focus();
  return { container, origin, showProject: (open: boolean) => rerender(view(open)) };
}

it("uses changed bindings in the launcher, palette, help and shortcut list and returns focus", async () => {
  const { container, origin } = await shell();
  await act(async () => {
    setBinding("palette", "Ctrl+J");
    setBinding("help", "F6");
    setBinding("shortcuts", "F7");
  });
  expect(container.querySelector('button[title$="(Ctrl+J)"]')).not.toBeNull();
  await press("k", { ctrlKey: true });
  expect(container.querySelector('[role="dialog"]')).toBeNull();
  await press("j", { ctrlKey: true });
  const input = container.querySelector('[role="combobox"]')!;
  expect(document.activeElement).toBe(input);
  expect(container.querySelector('[role="listbox"]')!.textContent).toContain("F6");
  await press("ArrowDown");
  expect(input.getAttribute("aria-activedescendant")).toBe(container.querySelector('[aria-selected="true"][role="option"]')!.id);
  await press("Tab");
  expect(document.activeElement).toBe(input);
  await press("Escape");
  expect(document.activeElement).toBe(origin);
  for (const key of ["F6", "F7"]) {
    await press(key);
    const dialog = container.querySelector('[role="dialog"]')!;
    expect(dialog.contains(document.activeElement)).toBe(true);
    expect(dialog.textContent).toContain("Ctrl+J");
    expect(dialog.textContent).toContain("F7");
    await press("Escape");
    expect(document.activeElement).toBe(origin);
  }
});

it("keeps rare actions reachable in simple mode and runs the selected command only once", async () => {
  setSimpleMode(true);
  const { container } = await shell();
  const launcher = container.querySelector<HTMLButtonElement>('button[title$="(Ctrl+K)"]')!;
  launcher.focus();
  await act(async () => launcher.click());
  const options = [...container.querySelectorAll('[role="option"]')];
  const index = options.findIndex(option => option.textContent?.includes(i18n.t("simple.turnOff")));
  expect(index).toBeGreaterThanOrEqual(0);
  for (let step = 0; step < index; step++) await press("ArrowDown");
  await press("Enter", { isComposing: true });
  await press("Enter", { repeat: true });
  expect(simpleModeOn()).toBe(true);
  const changed = vi.fn();
  window.addEventListener("speech-simple-mode", changed);
  try {
    await press("Enter");
    expect(changed).toHaveBeenCalledTimes(1);
    expect(simpleModeOn()).toBe(false);
    expect(container.querySelector('[role="dialog"]')).toBeNull();
    expect(document.activeElement).toBe(launcher);
  } finally {
    window.removeEventListener("speech-simple-mode", changed);
  }
});

it("offers New only in a project and ignores repeated or already handled presses", async () => {
  const { container, showProject } = await shell();
  const fresh = () => container.querySelector('button[title$="(Ctrl+N)"]');
  expect(fresh()).toBeNull();
  await press("n", { ctrlKey: true });
  expect(useStore.getState().fresh).toBe(initial.fresh);
  await showProject(true);
  expect(fresh()).not.toBeNull();
  document.addEventListener("keydown", event => event.preventDefault(), { once: true });
  await press("n", { ctrlKey: true });
  await press("n", { ctrlKey: true });
  await press("n", { ctrlKey: true, repeat: true });
  expect(useStore.getState().fresh).toBe(initial.fresh + 1);
  await showProject(false);
  expect(fresh()).toBeNull();
});

it("distinguishes unknown progress from a measured zero", async () => {
  const { container } = await shell();
  const progress = { ...initial.progress, stage: "working", msg: "Example" };
  await act(async () => useStore.setState({ progress: { ...progress, pct: null } }));
  const status = container.querySelector('[role="status"]')!;
  expect(status.textContent).toBe("Example");
  await act(async () => useStore.setState({ progress: { ...progress, pct: 0 } }));
  expect(status.textContent).toContain("0%");
});

async function openJournal(activities: Activity[]) {
  useStore.setState({ activities });
  const { container } = await shell();
  const trigger = [...container.querySelectorAll("button")].find(button => button.title === i18n.t("status.log"))!;
  trigger.focus();
  await act(async () => trigger.click());
  const log = container.querySelector<HTMLElement>('[role="log"]')!;
  expect(document.activeElement).toBe(log);
  const times = () => [...log.querySelectorAll("time")].map(time => time.textContent);
  return { trigger, log, times };
}

const journalTime = (ms: number) => new Date(ms).toLocaleTimeString(i18n.language);

it("folds only adjacent events and keeps an expanded run focused as the journal grows", async () => {
  const activities = ["Alpha", "Alpha", "Beta", "Alpha"].map((text, index) => ({
    text, t: 1000 * (index + 1), kind: "done" as const,
  }));
  const { trigger, log, times } = await openJournal(activities);
  expect(times()).toEqual([4000, 3000, 2000].map(journalTime));
  expect(log.textContent).toMatch(/Alpha.*Beta.*Alpha/);
  expect(log.querySelectorAll("button")).toHaveLength(2);
  const toggle = log.querySelector<HTMLButtonElement>("button[aria-expanded]")!;
  expect(toggle.textContent).toBe(i18n.t("r34journal.total", { total: "2" }));
  expect(toggle.getAttribute("aria-label")).toBe(i18n.t("r34journal.show", {
    total: "2", message: "Alpha", latest: journalTime(2000), kind: i18n.t("r34journal.done"), position: "3",
  }));
  await act(async () => toggle.focus());
  await act(async () => {
    // happy-dom does not perform the native Enter click.
    if (toggle.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))) toggle.click();
  });
  expect(toggle.getAttribute("aria-expanded")).toBe("true");
  expect(times()).toEqual([4000, 3000, 2000, 1000].map(journalTime));
  const updated = [...activities, { ...activities[3], t: 5000 }, { ...activities[3], t: 6000 }];
  await act(async () => useStore.setState({ activities: updated }));
  expect(document.activeElement).toBe(toggle);
  expect(times()).toEqual([6000, 3000, 2000, 1000].map(journalTime));
  const newest = log.querySelector<HTMLButtonElement>("button[aria-expanded]")!;
  expect(newest.textContent).toBe(i18n.t("r34journal.total", { total: "3" }));
  await act(async () => toggle.click());
  await act(async () => newest.click());
  expect(times()).toEqual([6000, 5000, 4000, 3000, 2000].map(journalTime));
  expect(useStore.getState().activities).toBe(updated);
  expect(updated).toHaveLength(6);
  await press("Escape");
  expect(log.isConnected).toBe(false);
  expect(document.activeElement).toBe(trigger);
  await act(async () => trigger.click());
  expect(document.querySelector('[role="log"] button[aria-expanded="true"]')).toBeNull();
});

it("keeps the focused run expanded when the oldest of 500 events rolls off", async () => {
  const history: Activity[] = Array.from({ length: 495 }, (_, t) => ({ t, kind: "done", text: "Earlier" }));
  const tail: Activity[] = ["Alpha", "Alpha", "Beta", "Alpha", "Alpha"].map((text, index) => ({
    t: (index + 1) * 1000, kind: "done", text,
  }));
  const activities = [...history, ...tail];
  const { log, times } = await openJournal(activities);
  const [recent, older] = log.querySelectorAll<HTMLButtonElement>("button[aria-expanded]");
  expect(recent.getAttribute("aria-label")).toContain(journalTime(5000));
  expect(older.getAttribute("aria-label")).toContain(journalTime(2000));
  expect(recent.getAttribute("aria-label")).not.toBe(older.getAttribute("aria-label"));
  await act(async () => older.focus());
  await act(async () => older.click());
  const updated = activities.slice(1).map(event => ({ ...event }));
  updated.push({ t: 6000, kind: "error", text: "New" });
  await act(async () => useStore.setState({ activities: updated }));
  expect(document.activeElement).toBe(older);
  expect(older.getAttribute("aria-expanded")).toBe("true");
  expect(times()).toEqual([6000, 5000, 3000, 2000, 1000, 494].map(journalTime));
  await press("Escape");
  expect(log.isConnected).toBe(false);
});

it("keeps the oldest disclosure focused when its first event expires but two remain", async () => {
  const activities: Activity[] = Array.from({ length: 500 }, (_, index) => ({
    t: (index + 1) * 1000, kind: "done", text: index < 3 ? "Alpha" : "Beta",
  }));
  const { log, times, trigger } = await openJournal(activities);
  const [newest, oldest] = log.querySelectorAll<HTMLButtonElement>("button[aria-expanded]");
  await act(async () => oldest.focus());
  await act(async () => oldest.click());
  expect(times()).toEqual([500000, 3000, 2000, 1000].map(journalTime));
  const updated = activities.slice(1).map(event => ({ ...event }));
  updated.push({ t: 501000, kind: "done", text: "Alpha" });
  await act(async () => useStore.setState({ activities: updated }));
  expect(document.activeElement).toBe(oldest);
  expect(oldest.getAttribute("aria-expanded")).toBe("true");
  expect(oldest.textContent).toBe(i18n.t("r34journal.total", { total: "2" }));
  expect(newest.getAttribute("aria-expanded")).toBe("false");
  expect(times()).toEqual([501000, 500000, 3000, 2000].map(journalTime));
  await press("Escape");
  expect(document.activeElement).toBe(trigger);
});

it("retains expansion when a single run loses and gains events in one refresh", async () => {
  const activities: Activity[] = [1000, 2000, 3000].map(t => ({ t, kind: "error", text: "Same" }));
  const { log, times } = await openJournal(activities);
  const toggle = log.querySelector<HTMLButtonElement>("button[aria-expanded]")!;
  await act(async () => toggle.focus());
  await act(async () => toggle.click());
  for (const start of [2000, 3000]) {
    const refreshed = activities.map((event, index) => ({ ...event, t: start + index * 1000 }));
    await act(async () => useStore.setState({ activities: refreshed }));
    expect(document.activeElement).toBe(toggle);
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    expect(times()).toEqual([start + 2000, start + 1000, start].map(journalTime));
  }
});

it("keeps a run expanded after deleting its latest event and restores log focus on removal", async () => {
  const activities: Activity[] = [1000, 2000, 3000].map(t => ({ t, kind: "done", text: "Alpha" }));
  const { log, times, trigger } = await openJournal(activities);
  const toggle = log.querySelector<HTMLButtonElement>("button[aria-expanded]")!;
  await act(async () => toggle.focus());
  await act(async () => toggle.click());
  await act(async () => useStore.setState({ activities: activities.slice(0, 2).map(event => ({ ...event })) }));
  expect(document.activeElement).toBe(toggle);
  expect(toggle.getAttribute("aria-expanded")).toBe("true");
  expect(times()).toEqual([2000, 1000].map(journalTime));
  await act(async () => useStore.setState({ activities: [] }));
  expect(document.activeElement).toBe(log);
  expect(times()).toHaveLength(0);
  await press("Escape");
  expect(document.activeElement).toBe(trigger);
});

it("returns focus to the journal when rollover leaves a singleton", async () => {
  const activities: Activity[] = Array.from({ length: 500 }, (_, index) => ({
    t: (index + 1) * 1000, kind: "done", text: index < 2 ? "Alpha" : "Beta",
  }));
  const { log, times, trigger } = await openJournal(activities);
  const [newest, oldest] = log.querySelectorAll<HTMLButtonElement>("button[aria-expanded]");
  await act(async () => oldest.focus());
  await act(async () => oldest.click());
  const updated = activities.slice(1);
  updated.push({ t: 501000, kind: "error", text: "New" });
  await act(async () => useStore.setState({ activities: updated }));
  expect(document.activeElement).toBe(log);
  expect(oldest.isConnected).toBe(false);
  expect(log.querySelectorAll("button[aria-expanded]")).toHaveLength(1);
  expect(newest.getAttribute("aria-expanded")).toBe("false");
  expect(log.textContent).toContain("Alpha");
  expect(times()).toEqual([501000, 500000, 2000].map(journalTime));
  await press("Escape");
  expect(document.activeElement).toBe(trigger);
});

it("matches surviving runs in sequence when an evicted event has the same timestamp", async () => {
  const activities: Activity[] = Array.from({ length: 500 }, (_, index) => ({
    t: Math.max(4, index) * 1000, kind: "done", text: ["Alpha", "Beta", "Alpha", "Alpha"][index] ?? "Later",
  }));
  const { log, times } = await openJournal(activities);
  const [later, alpha] = log.querySelectorAll<HTMLButtonElement>("button[aria-expanded]");
  await act(async () => alpha.focus());
  await act(async () => alpha.click());
  const updated = activities.slice(1).map(event => ({ ...event }));
  updated.push({ t: 500000, kind: "error", text: "New" });
  await act(async () => useStore.setState({ activities: updated }));
  expect(document.activeElement).toBe(alpha);
  expect(alpha.getAttribute("aria-expanded")).toBe("true");
  expect(later.getAttribute("aria-expanded")).toBe("false");
  expect(times()).toEqual([500000, 499000, 4000, 4000, 4000].map(journalTime));
});

it("names equal-sized runs by their localized kind even at identical times", async () => {
  const activities: Activity[] = [];
  for (const kind of ["done", "error", "agent", "done"] as const) {
    activities.push({ t: 1000, kind, text: "Same" }, { t: 1000, kind, text: "Same" });
  }
  const { log } = await openJournal(activities);
  const names = [...log.querySelectorAll("button[aria-expanded]")].map(button => button.getAttribute("aria-label"));
  expect(names).toHaveLength(4);
  expect(new Set(names).size).toBe(4);
  expect(names[0]).toContain(i18n.t("r34journal.done"));
  expect(names[1]).toContain(i18n.t("bridge.agent"));
  expect(names[2]).toContain(i18n.t("r34journal.error"));
  expect(names[3]).toContain(i18n.t("r34journal.done"));
});

it("keeps matching text from different kinds and targets separate and reports failed clearing", async () => {
  const clearJournal = vi.fn().mockRejectedValue(new Error("Clear rejected"));
  useStore.setState({ clearJournal });
  const activities: Activity[] = [
    { t: 1000, kind: "error", text: "Same" },
    { t: 2000, kind: "agent", text: "Same" },
    { t: 3000, kind: "agent", text: "Same", target: "other" },
  ];
  const { log, times } = await openJournal(activities);
  expect(times()).toEqual([3000, 2000, 1000].map(journalTime));
  expect(log.textContent?.match(/Same/g)).toHaveLength(3);
  expect(log.querySelector("button[aria-expanded]")).toBeNull();
  const clear = log.querySelector("button")!;
  expect(clear.textContent).toBe(i18n.t("status.clear"));
  clear.focus();
  await act(async () => clear.click());
  expect(clearJournal).toHaveBeenCalledTimes(1);
  expect(document.activeElement).toBe(log);
  expect(log.textContent).toMatch(/Clear rejected.*Same.*Same.*Same/);
});

it("keeps retimed and unchanged disclosures through language reloads, gaps and eviction", async () => {
  const original = i18n.language;
  const activities: Activity[] = ["Alpha", "Alpha", "Beta", "Beta"].map((text, index) => ({
    t: (index + 1) * 1000, kind: "done", text,
  }));
  const { log, times } = await openJournal(activities);
  const [beta, alpha] = log.querySelectorAll<HTMLButtonElement>("button[aria-expanded]");
  await act(async () => { alpha.click(); beta.click(); beta.focus(); });
  let persisted = activities.map(event => ({ ...event, t: event.text === "Alpha" ? event.t + 1 : event.t }));
  const loadJournal = vi.fn(async () => useStore.setState({ activities: persisted }));
  await act(async () => useStore.setState({ loadJournal }));
  expect(loadJournal).toHaveBeenCalledTimes(1);
  expect(document.activeElement).toBe(beta);
  expect(alpha.getAttribute("aria-expanded")).toBe("true");
  expect(times()).toEqual([4000, 3000, 2001, 1001].map(journalTime));
  await act(async () => alpha.focus());
  persisted = [
    { t: 500, kind: "agent", text: "Added" },
    { t: 1100, kind: "done", text: "Alpha" },
    { t: 2200, kind: "done", text: "Alpha" },
    { t: 2500, kind: "done", text: "Alpha" },
    ...persisted.slice(2),
  ];
  try {
    await act(async () => { await i18n.changeLanguage(original === "ru" ? "en" : "ru"); });
    expect(loadJournal).toHaveBeenCalledTimes(2);
    expect(document.activeElement).toBe(alpha);
    expect(alpha.getAttribute("aria-expanded")).toBe("true");
    expect(beta.getAttribute("aria-expanded")).toBe("true");
    expect(times()).toEqual([4000, 3000, 2500, 2200, 1100, 500].map(journalTime));
    persisted = persisted.slice(2).map(event => ({ ...event, t: event.t + 1000 }));
    await act(async () => loadJournal());
    expect(document.activeElement).toBe(alpha);
    expect(times()).toEqual([5000, 4000, 3500, 3200].map(journalTime));
  } finally {
    await act(async () => { await i18n.changeLanguage(original); });
  }
});

it.each(["older", "newer", "unfocused", "focused collapsed"])(
  "keeps the contributing disclosure and expanded times after a merge: %s", async scenario => {
    const activities: Activity[] = ["Alpha", "Alpha", "Beta", "Alpha", "Alpha"].map((text, index) => ({
      t: (index + 1) * 1000, kind: "done", text,
    }));
    const { log, times, trigger } = await openJournal(activities);
    const [newer, older] = log.querySelectorAll<HTMLButtonElement>("button[aria-expanded]");
    const expanded = scenario === "newer" ? newer : older;
    const retained = scenario === "focused collapsed" ? newer : expanded;
    await act(async () => {
      expanded.click();
      if (scenario === "unfocused") log.focus();
      else retained.focus();
    });
    const merged = activities.filter(event => event.text === "Alpha").map(event => ({ ...event }));
    await act(async () => useStore.setState({ activities: merged }));
    expect(log.querySelectorAll("button[aria-expanded]")).toHaveLength(1);
    expect(log.querySelector("button[aria-expanded]")).toBe(retained);
    expect(document.activeElement).toBe(scenario === "unfocused" ? log : retained);
    expect(retained.getAttribute("aria-expanded")).toBe("true");
    expect(retained.textContent).toBe(i18n.t("r34journal.total", { total: "4" }));
    expect(times()).toEqual([5000, 4000, 2000, 1000].map(journalTime));
    await press("Escape");
    expect(document.activeElement).toBe(trigger);
  },
);

it("does not transfer focus or expansion to an equal-text run with another target", async () => {
  const activities: Activity[] = ["first", "first", "second", "second"].map((target, index) => ({
    t: (index + 1) * 1000, kind: "agent", text: "Same", target,
  }));
  const { log, times } = await openJournal(activities);
  const [second, first] = log.querySelectorAll<HTMLButtonElement>("button[aria-expanded]");
  await act(async () => { first.focus(); first.click(); });
  await act(async () => useStore.setState({ activities: activities.slice(2) }));
  expect(document.activeElement).toBe(log);
  expect(log.querySelector("button[aria-expanded]")).toBe(second);
  expect(second.getAttribute("aria-expanded")).toBe("false");
  expect(times()).toEqual([4000].map(journalTime));
});

it("updates expanded timestamps and disclosure names when the language changes", async () => {
  const original = i18n.language;
  const other = original === "ru" ? "en" : "ru";
  const event: Activity = { t: 1000, kind: "agent", text: "", verb: "Action", target: "Example" };
  const { log, times } = await openJournal([event, { ...event, t: 2000 }]);
  const toggle = log.querySelector<HTMLButtonElement>("button[aria-expanded]")!;
  await act(async () => toggle.focus());
  await act(async () => toggle.click());
  const before = toggle.getAttribute("aria-label");
  try {
    await act(async () => { await i18n.changeLanguage(other); });
    const message = i18n.t("journal.line", { verb: event.verb, kind: "", target: " " + i18n.t("journal.quoted", { name: event.target }) });
    expect(log.textContent).toContain(message);
    expect(toggle.getAttribute("aria-label")).not.toBe(before);
    expect(toggle.getAttribute("aria-label")).toBe(i18n.t("r34journal.hide", {
      total: "2", message, latest: journalTime(2000), kind: i18n.t("bridge.agent"), position: "1",
    }));
    expect(times()).toEqual([2000, 1000].map(journalTime));
    expect(document.activeElement).toBe(toggle);
  } finally {
    await act(async () => { await i18n.changeLanguage(original); });
  }
});
