import { getClientRect } from "@dnd-kit/core";
import type { Block, SpeechProject } from "../../lib/speech";
import { rowId, SCROLLER } from "./blockRows";

export function applyBlockDrop(project: SpeechProject, active: string, target: string, selected: readonly string[]): SpeechProject | null {
  const moving = new Set(selected.includes(active) ? selected : [active]);
  if (!active || !target || moving.has(target)) return null;

  const moved: Block[] = [];
  let foundActive = false;
  let destination = -1;
  let insertAt = 0;
  const remaining = project.chapters.map((chapter, index) => {
    const kept: Block[] = [];
    for (const block of chapter.blocks) {
      if (block.id === target) {
        destination = index;
        insertAt = kept.length + (foundActive ? 1 : 0);
      }
      if (block.id === active) foundActive = true;
      if (moving.has(block.id)) moved.push(block);
      else kept.push(block);
    }
    return kept;
  });
  if (!foundActive || destination < 0) return null;

  const blocks = remaining[destination];
  remaining[destination] = blocks.slice(0, insertAt).concat(moved, blocks.slice(insertAt));
  let changed = false;
  project.chapters.forEach((chapter, index) => {
    const next = remaining[index];
    if (next.length === chapter.blocks.length && next.every((block, i) => block === chapter.blocks[i])) return;
    chapter.blocks = next;
    changed = true;
  });
  return changed ? project : null;
}

const listSelector = `[${SCROLLER}]`;
const rowSelector = `[id^="${rowId("")}"], [data-cold-block]`;

export function currentPointerDrop(
  owner: Document, active: string, over: string, point: { x: number; y: number }, intendedY = point.y,
): boolean {
  const { x, y } = point;
  const view = owner.defaultView;
  if (!view || !over || ![x, y, intendedY].every(Number.isFinite)) return false;
  const target = owner.getElementById(rowId(over));
  const list = target?.closest(listSelector);
  if (!target || !list || target.closest("[data-cold-block]")) return false;
  const source = owner.getElementById(rowId(active));
  if (source && source.closest(listSelector) !== list) return false;

  const rect = list.getBoundingClientRect();
  const left = Math.max(0, rect.left);
  const right = Math.min(view.innerWidth, rect.right);
  const top = Math.max(0, rect.top);
  const bottom = Math.min(view.innerHeight, rect.bottom);
  if (x < left || x >= right || y < top || y >= bottom) return false;

  const slot = getClientRect(target, { ignoreTransform: true });
  if (slot.height <= 0 || slot.width <= 0 || slot.bottom <= top || slot.top >= bottom || slot.right <= left || slot.left >= right) return false;
  const tolerance = Math.min(40, Math.max(12, slot.height / 3));
  if (intendedY < slot.top - tolerance || intendedY > slot.bottom + tolerance) return false;

  for (const hit of owner.elementsFromPoint(x, y)) {
    if (hit.closest(listSelector) !== list) continue;
    const row = hit.closest(rowSelector);
    if (!row || row.id === rowId(active)) continue;
    return !row.hasAttribute("data-cold-block");
  }
  return true;
}
