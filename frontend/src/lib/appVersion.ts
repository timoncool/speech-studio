declare const __APP_VERSION__: string;

declare global {
  interface Window {
    readonly __SPEECH_STUDIO_VERSION__?: unknown;
  }
}

const versionPattern = /^(?:0|[1-9]\d*)(?:\.(?:0|[1-9]\d*)){2}(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$/;

export function appVersion(): string {
  const version = window.__SPEECH_STUDIO_VERSION__;
  return typeof version === "string" && versionPattern.test(version) ? version : __APP_VERSION__;
}
