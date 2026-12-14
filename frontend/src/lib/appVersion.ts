declare const __APP_VERSION__: string;

declare global {
  interface Window {
    readonly __SPEECH_STUDIO_VERSION__?: string;
  }
}

// Tauri supplies the running package version. Standalone web builds use Vite's value.
export const appVersion = (typeof window !== "undefined" && window.__SPEECH_STUDIO_VERSION__) || __APP_VERSION__;
