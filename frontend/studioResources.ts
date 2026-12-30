import { readdirSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { searchForWorkspaceRoot } from "vite";

// Vite checks both the physical filename and the complete ?raw module ID.
// Allow only the public articles bundled by the UI, not the whole repository.
const docs = new URL("../docs/", import.meta.url);
const articles = readdirSync(docs).filter(name => /^VOICE-TRANSFER(?:-[A-Z]{2})?\.md$/.test(name));
const files = [new URL("../CHANGELOG.md", import.meta.url), ...articles.map(name => new URL(name, docs))];
export const studioResources = [
  searchForWorkspaceRoot(process.cwd()),
  ...files.flatMap(file => [fileURLToPath(file), fileURLToPath(file) + "?raw"]),
];
