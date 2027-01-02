import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "./index.css";
import "./skins.css";
import "./studioMotion.css";
import { choices } from "./lib/skinImport";
import { installSkins } from "./lib/skins";
import "./lib/i18n";
import FirstRun from "./components/setup/FirstRun";
import App from "./App.tsx";
import TalkWidget from "./components/talk/TalkWidget";
import { startBridge } from "./lib/mcpBridge";
import { applyTheme, savedTheme } from "./lib/theme";
import { installMasterVolume } from "./lib/masterVolume";

applyTheme(savedTheme());

installMasterVolume();
// the widget is a second window of the same studio, not one the agent drives
const params = new URLSearchParams(window.location.search);
const setupPreview = (import.meta.env.DEV || import.meta.env.MODE === "preview") && params.has("setup");
const widget = params.has("widget");
installSkins(choices,widget);
// a browser's widget popup asked to close itself; the desktop shell closes its window before the page loads
if (widget && params.has("close")) window.close();
if (widget) document.documentElement.classList.add("talk-widget");
else if (!setupPreview) startBridge();

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    {widget ? <TalkWidget /> : setupPreview ? <div className="flex h-dvh flex-col"><FirstRun /></div> : <App />}
  </StrictMode>,
);
