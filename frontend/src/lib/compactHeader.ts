import { useSyncExternalStore } from "react";

const key = "speech-studio:compact-header";
function subscribe(callback: () => void) {
  window.addEventListener(key, callback);
  window.addEventListener("storage", callback);
  return () => {
    window.removeEventListener(key, callback);
    window.removeEventListener("storage", callback);
  };
}
function current() {
  try { return localStorage.getItem(key) === "1"; } catch { return false; }
}
export function useCompactHeader() {
  return useSyncExternalStore(subscribe,current,current);
}
export function setCompactHeader(value: boolean) {
  localStorage.setItem(key, value ? "1" : "0");
  window.dispatchEvent(new Event(key));
}
