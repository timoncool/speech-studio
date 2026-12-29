import { useCallback, useEffect, useRef, useState } from "react";
import { pageZoom, UI_SCALE_EVENT } from "./uiScale";

type Position = { x: number; y: number };

export type Floatable = {
  floating: boolean;
  pos: Position;
  panelRef: React.RefCallback<HTMLDivElement>;
  pop: () => void;   // оторвать в float
  dock: () => void;  // вернуть в шапку
  dragging: boolean;
  onDragStart: (e: React.PointerEvent<HTMLDivElement>) => void;
};

function readSetting(key: string) {
  try {
    return localStorage.getItem(key);
  } catch (error) {
    console.error("[ERROR] reading floating panel setting:", key, error);
    return null;
  }
}

function writeSetting(key: string, value: string) {
  try {
    localStorage.setItem(key, value);
  } catch (error) {
    console.error("[ERROR] saving floating panel setting:", key, error);
  }
}

// Докнут в шапке ↔ оторван во float и таскается по всему окну. Позиция и режим — в localStorage.
export function useFloatable(key: string, initial: Position): Floatable {
  const [floating, setFloating] = useState(() => readSetting(`fl:${key}:on`) === "1");
  const [pos, setPos] = useState<Position>(() => {
    const saved = readSetting(`fl:${key}:pos`);
    if (saved === null) return initial;
    try {
      const point = JSON.parse(saved);
      if (!Number.isFinite(point?.x) || !Number.isFinite(point?.y)) {
        console.error("[ERROR] invalid floating panel coordinates:", key);
        return initial;
      }
      return { x: point.x, y: point.y };
    } catch (error) {
      console.error("[ERROR] restoring floating panel position:", key, error);
      return initial;
    }
  });
  const [dragging, setDragging] = useState(false);
  const drag = useRef<{ id: number; handle: HTMLElement; offset: Position } | null>(null);

  useEffect(() => { writeSetting(`fl:${key}:on`, floating ? "1" : "0"); }, [key, floating]);
  useEffect(() => { writeSetting(`fl:${key}:pos`, JSON.stringify(pos)); }, [key, pos]);

  const endDrag = useCallback(() => {
    const active = drag.current;
    if (!active) return;
    drag.current = null;
    if (active.handle.hasPointerCapture(active.id)) active.handle.releasePointerCapture(active.id);
    setDragging(false);
  }, []);

  const onDragStart = useCallback((e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0 || !e.isPrimary || drag.current) return;
    const z = pageZoom();
    e.currentTarget.setPointerCapture(e.pointerId);
    drag.current = {
      id: e.pointerId, handle: e.currentTarget,
      offset: { x: e.clientX / z - pos.x, y: e.clientY / z - pos.y },
    };
    setDragging(true);
    e.preventDefault();
  }, [pos]);

  const panelRef = useCallback((panel: HTMLDivElement | null) => {
    if (!panel) return;
    const fit = (pointer?: PointerEvent) => {
      const z = pageZoom();
      const width = window.innerWidth / z;
      const height = window.innerHeight / z;
      if (width <= 0 || height <= 0) return;
      const margin = 4;
      // Measure after constraining both axes: wrapping a label can change the panel height.
      panel.style.maxWidth = `${Math.max(0, Math.floor(width - 2 * margin))}px`;
      panel.style.maxHeight = `${Math.max(0, Math.floor(height - 2 * margin))}px`;
      const rect = panel.getBoundingClientRect();
      const maxX = width - margin - rect.width / z;
      const maxY = height - margin - rect.height / z;
      const offset = drag.current?.offset;
      const target = pointer && offset && {
        x: pointer.clientX / z - offset.x,
        y: pointer.clientY / z - offset.y,
      };
      setPos((previous) => {
        const point = target ?? previous;
        const x = Math.max(margin, Math.min(maxX, point.x));
        const y = Math.max(margin, Math.min(maxY, point.y));
        return previous.x === x && previous.y === y ? previous : { x, y };
      });
    };
    const measure = () => fit();
    const move = (e: PointerEvent) => {
      if (drag.current?.id === e.pointerId) fit(e);
    };
    const finish = (e: PointerEvent) => {
      if (drag.current?.id !== e.pointerId) return;
      endDrag();
      measure();
    };
    measure();
    const sizes = new ResizeObserver(measure);
    sizes.observe(panel);
    window.addEventListener("resize", measure);
    window.addEventListener(UI_SCALE_EVENT, measure);
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", finish);
    window.addEventListener("pointercancel", finish);
    panel.addEventListener("lostpointercapture", finish);
    window.addEventListener("blur", endDrag);
    return () => {
      sizes.disconnect();
      window.removeEventListener("resize", measure);
      window.removeEventListener(UI_SCALE_EVENT, measure);
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", finish);
      window.removeEventListener("pointercancel", finish);
      panel.removeEventListener("lostpointercapture", finish);
      window.removeEventListener("blur", endDrag);
      endDrag();
    };
  }, [endDrag]);

  return {
    floating, pos, dragging, panelRef,
    pop: () => setFloating(true),
    dock: () => setFloating(false),
    onDragStart,
  };
}

// Слот в шапке для докнутых баров (порталим сюда).
export function dockSlot(): HTMLElement | null {
  return typeof document !== "undefined" ? document.getElementById("dock-slot") : null;
}
