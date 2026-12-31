import "../support/initialLanguage";
import i18n from "../../src/lib/i18n";
import { act } from "react";
import { expect, it, vi } from "vitest";
import ProfileSlot from "../../src/components/ProfileSlot";
import { profileRegistry, resolveProfile, type ModelRoute, type ProfileBinding } from "../../src/lib/modelRoutes";
import { mount } from "../support/mounted";

function route(): ModelRoute {
  const route_id = "r1-" + "a".repeat(64);
  return {
    route_id, model: "parakeet-v3", engine: "audio.cpp", family: "parakeet_tdt",
    task: "asr", mode: "offline", profile_slug: "tcpp_vocab", profile_stage: "asr",
    release_id: "release", generation: "g", backend: "cpu", requested_backend: "cpu",
    planned_backend: "cpu", requested_device: null, actual_device: "cpu",
    selectable: true, usable: true, running: true, identity_reason: null, selection_reason: null, reason: null,
    profile_params: { session: {}, request: {} },
    packages: [{
      route_id, release_id: "release", generation: "g", unitId: "parakeet", variant: "q8_0",
      installed: true, selected: true, busy: false, downloadBytes: 0, files: [], package: null,
    }],
  };
}

function binding(row = route()): ProfileBinding {
  const result = resolveProfile([row], row, row.packages[0], "asr");
  if (!result) throw new Error("missing profile");
  return result;
}

function vocabularyBinding() {
  const row = route();
  row.profile_params.request.vocabulary = { type: "array", items: { type: "string" } };
  return binding(row);
}

async function edit(area: HTMLTextAreaElement, text: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(area, text);
    area.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

function action(container: HTMLElement, key: "tcppVocabulary.apply" | "tcppVocabulary.cancel") {
  const button = Array.from(container.querySelectorAll("button")).find(item => item.textContent === i18n.t(key));
  if (!button) throw new Error(key);
  return button;
}

it("keeps the real slot hidden without a vocabulary rule, including stale and live routes", async () => {
  const selected = binding();
  const values = { route_id: selected.route_id, session: {}, request: {} };
  const { container } = await mount(<ProfileSlot binding={selected} values={values} allowed onChange={vi.fn()} />);
  expect(container.querySelector("textarea")).toBeNull();
  const row = route();
  const pkg = row.packages[0];
  row.mode = "streaming";
  expect(resolveProfile([row], row, pkg, "asr")).toBeNull();
  row.mode = "offline";
  pkg.release_id = "other";
  expect(resolveProfile([row], row, pkg, "asr")).toBeNull();
  pkg.release_id = "release";
  row.generation = "new";
  expect(resolveProfile([row], row, pkg, "asr")).toBeNull();
});

it("rejects missing or switched targets on the same backend", () => {
  const row = route();
  const pkg = row.packages[0];
  row.requestedTargetId = row.plannedTargetId = pkg.targetId = "one";
  row.revision = pkg.revision = "rev";
  expect(resolveProfile([row], row, pkg, "asr")).toBeNull();
  row.targets = ["one", "two"].map(targetId => ({
    targetId, kind: "cpu", backend: "cpu", capability: "asr", state: "ready",
    reason: null, requiredBytes: null, availableBytes: null,
  }));
  expect(resolveProfile([row], row, pkg, "asr")).not.toBeNull();
  row.requestedTargetId = row.plannedTargetId = "two";
  expect(resolveProfile([row], row, pkg, "asr")).toBeNull();
});

it("carries an ordered vocabulary through the real profile slot without coercing it to text", async () => {
  const selected = vocabularyBinding();
  const values = { route_id: selected.route_id, session: {}, request: {} };
  const change = vi.fn();
  const { container } = await mount(<ProfileSlot binding={selected} values={values} allowed onChange={change} />);
  expect(container.querySelector(".dictation-field button[aria-label]")).not.toBeNull();
  await edit(container.querySelector("textarea")!, "New Town\nТула\nNew Town");
  await act(async () => action(container, "tcppVocabulary.apply").click());
  expect(change).toHaveBeenCalledExactlyOnceWith({ ...values, request: { vocabulary: ["New Town", "Тула", "New Town"] } });
});

it("keeps vocabulary dictation unavailable with a disallowed profile", async () => {
  const selected = vocabularyBinding();
  const values = { route_id: selected.route_id, session: {}, request: {} };
  const { container } = await mount(<ProfileSlot binding={selected} values={values} allowed={false} onChange={vi.fn()} />);
  expect(container.querySelector<HTMLButtonElement>(".dictation-field button[aria-label]")?.disabled).toBe(true);
  expect(container.querySelector<HTMLTextAreaElement>("textarea")?.disabled).toBe(true);
});

it("shows a rejected change rather than silently losing the list in a scalar-only slot", async () => {
  const selected = vocabularyBinding();
  const values = { route_id: selected.route_id, session: {}, request: {} };
  const change = vi.fn();
  const { container } = await mount(<ProfileSlot binding={selected} values={values} allowed onChange={change} />);
  // A late capability refresh removes the array contract before the event is delivered.
  Object.assign(selected.rules.request, { vocabulary: { type: "boolean" } });
  const area = container.querySelector("textarea")!;
  await edit(area, "New Town");
  await act(async () => action(container, "tcppVocabulary.apply").click());
  expect(container.querySelector("[role=alert]")).not.toBeNull();
  expect(change).not.toHaveBeenCalled();
  await act(async () => { area.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "Escape" })); });
  expect(area.value).toBe("");
  expect(container.querySelector("[role=alert]")).toBeNull();
});

it("discards a rejected draft when the slot switches release and returns", async () => {
  const selected = vocabularyBinding();
  const values = { route_id: selected.route_id, session: {}, request: {} };
  const change = vi.fn();
  const slot = (release_id: string) => <ProfileSlot binding={{ ...selected, release_id }}
    values={values} allowed onChange={change} />;
  const { container, rerender } = await mount(slot("first"));
  await edit(container.querySelector("textarea")!, "New Town");
  Object.assign(selected.rules.request, { vocabulary: { type: "boolean" } });
  await act(async () => action(container, "tcppVocabulary.apply").click());
  expect(container.querySelector("[role=alert]")).not.toBeNull();
  Object.assign(selected.rules.request, { vocabulary: { type: "array", items: { type: "string" } } });
  for (const release of ["second", "first"]) {
    await rerender(slot(release));
    expect(container.querySelector("textarea")!.value).toBe("");
    expect(container.querySelector("[role=alert]")).toBeNull();
  }
  expect(change).not.toHaveBeenCalled();
});

it("preserves case, phrases and duplicates across replacement, cancellation and clearing", async () => {
  const { Renderer } = profileRegistry("tcpp_vocab")!;
  const change = vi.fn(() => true);
  const props = { ...vocabularyBinding(), session: {}, allowed: true, onChange: change };
  const request = { return_timestamps: true };
  const { container, rerender } = await mount(<Renderer {...props} request={request} />);
  const area = container.querySelector("textarea")!;
  const apply = () => action(container, "tcppVocabulary.apply");
  await edit(area, "Ёж\n \nNew Town");
  expect(container.querySelector("[role=alert]")).not.toBeNull();
  expect(apply().disabled).toBe(true);
  await act(async () => action(container, "tcppVocabulary.cancel").click());
  expect(change).not.toHaveBeenCalled();
  const vocabulary = ["Ёж", "New Town", "ёж", "Ёж"];
  await edit(area, vocabulary.join("\n"));
  await act(async () => apply().click());
  expect(change).toHaveBeenCalledWith("request", "vocabulary", vocabulary);
  const saved = { ...request, vocabulary };
  await rerender(<Renderer {...props} request={saved} />);
  const reopened = container.querySelector("textarea")!;
  expect(reopened.value).toBe(vocabulary.join("\n"));
  await edit(reopened, "");
  await act(async () => apply().click());
  expect(change).toHaveBeenLastCalledWith("request", "vocabulary", undefined);
  expect(saved).toEqual({ return_timestamps: true, vocabulary });
});
