import { afterEach, describe, expect, it } from "vitest";
import { comboOf, setBinding, unclaimedDelete } from "../src/lib/shortcuts";

const press = (key: string, code: string, mods: Partial<Pick<KeyboardEvent, "ctrlKey" | "shiftKey" | "altKey" | "metaKey" | "defaultPrevented">> = {}) =>
  ({ key, code, ctrlKey: false, shiftKey: false, altKey: false, metaKey: false, defaultPrevented: false, ...mods }) as KeyboardEvent;

describe("comboOf", () => {
  it("names letters and digits by their place, whatever the layout", () => {
    expect(comboOf(press("л", "KeyK", { ctrlKey: true }))).toBe("Ctrl+K");
    expect(comboOf(press("k", "KeyK", { metaKey: true }))).toBe("Ctrl+K");
    expect(comboOf(press("1", "Digit1", { ctrlKey: true }))).toBe("Ctrl+1");
    expect(comboOf(press("Я", "KeyZ", { ctrlKey: true, shiftKey: true }))).toBe("Ctrl+Shift+Z");
  });
  it("keeps typed punctuation as it is, Shift inside it", () => {
    expect(comboOf(press("?", "Slash", { shiftKey: true }))).toBe("?");
    expect(comboOf(press(",", "Comma", { ctrlKey: true }))).toBe("Ctrl+,");
    expect(comboOf(press("б", "Comma", { ctrlKey: true }))).toBe("Ctrl+,");
  });
  it("names other keys and waits while only modifiers are held", () => {
    expect(comboOf(press("F1", "F1"))).toBe("F1");
    expect(comboOf(press("F10", "F10", { shiftKey: true }))).toBe("Shift+F10");
    expect(comboOf(press(" ", "Space", { altKey: true }))).toBe("Alt+Space");
    expect(comboOf(press("Control", "ControlLeft", { ctrlKey: true }))).toBeNull();
  });
});

describe("deleting blocks by the Delete key", () => {
  afterEach(() => { for (const id of ["search", "undo", "redo"] as const) setBinding(id, null); });

  it("takes the plain Delete and nothing else", () => {
    expect(unclaimedDelete(press("Delete", "Delete"))).toBe(true);
    expect(unclaimedDelete(press("Delete", "Delete", { ctrlKey: true }))).toBe(false);
    expect(unclaimedDelete(press("Delete", "Delete", { shiftKey: true }))).toBe(false);
  });

  it("keeps the block for a key another handler already answered", () => {
    expect(unclaimedDelete(press("Delete", "Delete", { defaultPrevented: true }))).toBe(false);
  });

  it("keeps the block while an action is bound to Delete", () => {
    setBinding("search", "Delete");
    expect(unclaimedDelete(press("Delete", "Delete"))).toBe(false);
    setBinding("search", null);
    expect(unclaimedDelete(press("Delete", "Delete"))).toBe(true);
  });
});
