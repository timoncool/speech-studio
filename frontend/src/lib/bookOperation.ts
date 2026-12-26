import { useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ApiError, WINDOW_ID } from "./api";
import { newBookRequest, speechApi, type BookPreview, type BookRequest } from "./speech";
import { errorText } from "./voices";

type Phase = "uploading" | "processing" | "canceling" | "cancelled" | null;
type Kind = "preview" | "chapter" | "count" | "apply";
type Active = {
  request: BookRequest;
  kind: Kind;
  onServer: boolean;
  cancellation?: Promise<void>;
};

export function useBookOperation() {
  const { t } = useTranslation();
  const current = useRef<Active | null>(null);
  const [phase, setPhase] = useState<Phase>(null);
  const [kind, setKind] = useState<Kind | null>(null);
  const [error, setError] = useState<string | null>(null);

  const discard = () => {
    const active = current.current;
    current.current = null;
    active?.request.controller.abort();
  };
  useLayoutEffect(() => discard, []);

  const describe = (cause: unknown, request: BookRequest) => {
    if (cause instanceof ApiError && cause.code === "network") return t("downloads.errNetwork");
    return errorText(cause).replaceAll(request.id, "").replaceAll(WINDOW_ID, "").trim() || t("common.error");
  };

  const run = async <T>(
    next: Kind, send: (request: BookRequest, uploaded: () => void) => Promise<T>, beforeSubmit?: () => Promise<void>,
  ): Promise<T | null> => {
    if (current.current?.kind === "count" || current.current?.kind === "apply") return null;
    discard();
    const request = newBookRequest();
    const active: Active = { request, kind: next, onServer: false };
    current.current = active;
    setError(null);
    setKind(next);
    setPhase(next === "preview" ? "uploading" : "processing");
    try {
      if (beforeSubmit) await beforeSubmit();
      if (current.current !== active) return null;
      active.onServer = next === "count" || next === "apply";
      const result = await send(request, () => {
        if (current.current !== active || active.onServer) return;
        active.onServer = true;
        setPhase("processing");
      });
      return current.current === active ? result : null;
    } catch (cause) {
      // The original request can fail from server cancellation before the acknowledgement arrives.
      if (active.cancellation) await active.cancellation;
      if (current.current === active) setError(describe(cause, request));
      return null;
    } finally {
      if (current.current === active) {
        current.current = null;
        setPhase(null);
      }
    }
  };

  const cancel = async () => {
    const active = current.current;
    if (!active) return;
    if (active.cancellation) return active.cancellation;
    setError(null);
    if (active.onServer) {
      setPhase("canceling");
      active.cancellation = speechApi.cancelBookImport(active.request.id).then(() => {
        if (current.current !== active) return;
        discard();
        setPhase("cancelled");
      }, (cause: unknown) => {
        if (current.current !== active) return;
        active.cancellation = undefined;
        setPhase("processing");
        setError(`${t("book.cancelFailed")}: ${describe(cause, active.request)}`);
      });
      return active.cancellation;
    }
    discard();
    setPhase("cancelled");
  };

  return { run, cancel, discard, phase, kind, error };
}

/** One preview per picker. start replaces the previous file and returns null for stale, failed
 * or cancelled reads. A failed server cancellation leaves the same start pending and retryable. */
export function useBookPreview(): {
  start(file: File): Promise<BookPreview | null>;
  cancel(): Promise<void>;
  phase: Phase;
  error: string | null;
} {
  const { run, cancel, phase, error } = useBookOperation();
  return {
    start: (file) => run("preview", (request, uploaded) => speechApi.bookPreview(file, request, uploaded)),
    cancel, phase, error,
  };
}
