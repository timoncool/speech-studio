import { createContext } from "react";
import type { CaptureDriver } from "./transport";
import type { AuthorIpaRequest } from "../ipaAnnotations";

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
  ipa?: AuthorIpaRequest | null;
  ipaReason?: "acting_window_only";
  pid: string;
  revision: number;
  scopes: ReadonlyMap<string, ActingScope>;
};

export const ActingContext = createContext<ActingEditor | null>(null);
