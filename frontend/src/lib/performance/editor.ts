import { createContext } from "react";
import type { BatchDriver } from "./batch";
import type { CaptureDriver } from "./transport";
import type { LineDriver } from "./lineEditor";
import type { Audition } from "./managedTake";
import type { StyleProvider } from "./roleStyles";
import type { AuthorIpaRequest } from "../ipaAnnotations";

export type ActingScope = {
  batch?: BatchDriver;
  audition?: Audition;
  capture?: CaptureDriver;
  line?: LineDriver | null;
  lineReason?: "line_contract_missing";
  role: string | null;
  styleRevision?: string;
  defaultStyleRevision?: string;
  source: "inherit" | "explicit" | "off";
  linkedTakes: readonly number[];
  actions: readonly "unlink"[];
  reason?: "unavailable_handler";
};

export type ActingEditor = {
  style?: StyleProvider;
  ipa?: AuthorIpaRequest | null;
  ipaReason?: "acting_window_only";
  pid: string;
  revision: number;
  scopes: ReadonlyMap<string, ActingScope>;
};

export const ActingContext = createContext<ActingEditor | null>(null);
