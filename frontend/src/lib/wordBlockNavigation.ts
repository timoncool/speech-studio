import { coveringLayerOpen } from "./escape";
import { textWords } from "./readAlong";
import { binding, modalOpen, SHORTCUT_IDS, typingIn } from "./shortcuts";
import type { Take } from "./speech";

export function navigationArrow(e: KeyboardEvent): boolean {
  if (!/^Arrow(Left|Right|Up|Down)$/.test(e.key) || e.defaultPrevented || e.isComposing || e.keyCode === 229 ||
      e.ctrlKey || e.altKey || e.metaKey || e.shiftKey || typingIn(e.target) ||
      modalOpen() || coveringLayerOpen() || window.getSelection()?.isCollapsed === false ||
      document.querySelector('[role="menu"],[role="listbox"],[aria-grabbed="true"],dialog[open]') ||
      SHORTCUT_IDS.some(id => binding(id) === e.key)) return false;
  return !e.composedPath().some(node => node instanceof Element && node.matches(
    'input,textarea,select,button,a,summary,audio,video,[contenteditable],[role="button"],[role="slider"],[role="switch"],[role="checkbox"],[role="radio"],[role="textbox"],[role="combobox"],[role^="menu"],[role="spinbutton"],[role="tab"],[role="link"],[role="option"]'
  ));
}

function normalized(word: string) {
  return word.normalize("NFC").toLowerCase().replace(/\+|\u0301/gu, "").replaceAll("’", "'");
}

export function wordTarget(text: string, take: Take, at: number, step: -1 | 1): number | null {
  const timed = take.qc?.timed;
  if (!take.qc?.text_checked || !Array.isArray(timed) || take.text !== text || !take.key ||
      !Number.isFinite(at) || !Number.isFinite(take.duration)) return null;
  const [from, to] = take.cut ?? [0, take.duration];
  if (!Number.isFinite(from) || !Number.isFinite(to) || from < 0 || to > take.duration || from >= to) return null;
  const words = textWords(text);
  if (words.length !== timed.length) return null;
  let previousEnd = from;
  let target: number | null = null;
  for (const [i, mark] of timed.entries()) {
    if (!Array.isArray(mark) || mark.length !== 3) return null;
    const [heard, start, end] = mark;
    const [left, right] = words[i];
    if (typeof heard !== "string" || normalized(heard) !== normalized(text.slice(left, right)) ||
        !Number.isFinite(start) || !Number.isFinite(end) || start < previousEnd || end <= start || end > to) return null;
    if (step === -1 && end <= at) target = start;
    if (step === 1 && start > at && target === null) target = start;
    previousEnd = end;
  }
  return target;
}
