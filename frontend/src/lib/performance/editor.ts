import { createContext } from "react";
import type { CaptureDriver } from "./transport";

export type ActingScope = {
  capture?: CaptureDriver;
  role: string | null;
  styleRevision?: string;
  defaultStyleRevision?: string;
  source: "inherit" | "explicit" | "off";
  linkedTakes: readonly number[];
  actions: readonly "unlink"[];
  reason?: "unavailable_handler";
};

export type ActingEditor = {
  pid: string;
  revision: number;
  scopes: ReadonlyMap<string, ActingScope>;
};

export const ActingContext = createContext<ActingEditor | null>(null);
