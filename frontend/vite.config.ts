import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { readFileSync } from "node:fs";
import { studioResources } from "./studioResources.ts";

// Единый источник версии — tauri.conf.json (бампается при релизе). Прокидываем в бандл как __APP_VERSION__.
const appVersion = JSON.parse(readFileSync(new URL("../desktop/src-tauri/tauri.conf.json", import.meta.url), "utf-8")).version;

// https://vite.dev/config/
export default defineConfig({
  plugins: [react(), tailwindcss(), {
    name: "acting-editor-entry",
    generateBundle(_, bundle) {
      const chunks = Object.values(bundle).filter(item => item.type === "chunk");
      const stores = chunks.flatMap(chunk => chunk.moduleIds
        .filter(id => /[/\\]src[/\\]store\.ts(?:[?#]|$)/.test(id))
        .map(() => chunk.fileName));
      const page = chunks.find(chunk => chunk.isEntry && chunk.name === "index");
      const bridge = chunks.find(chunk => chunk.isEntry && chunk.fileName === "assets/acting-editor.js");
      if (stores.length !== 1 || !page?.imports.includes(stores[0]) || !bridge?.imports.includes(stores[0])) {
        this.error("The page and acting editor must import one shared store");
      }
    },
    transformIndexHtml(_, context) {
      if (!context.bundle) return;
      // Standalone traces UI resources from index.html; preload without executing the editor.
      return [{ tag: "link", attrs: { rel: "modulepreload", href: "./assets/acting-editor.js" } }];
    },
    configureServer(server) {
      server.middlewares.use((request, response, next) => {
        if (request.url?.split("?")[0] !== "/assets/acting-editor.js") return next();
        response.setHeader("Content-Type", "text/javascript");
        response.end('export * from "/src/acting-editor.ts";');
      });
    },
  }],
  build: {
    rolldownOptions: {
      input: { index: "index.html", "acting-editor": "src/acting-editor.ts" },
      preserveEntrySignatures: "strict",
      output: {
        entryFileNames: chunk => chunk.name === "acting-editor"
          ? "assets/acting-editor.js" : "assets/[name]-[hash].js",
      },
    },
  },
  base: "./", // portable: assets load from any path (FastAPI-served / file://)
  preview: {
    proxy: { "^/(?!$|[?]|index[.]html|assets/|favicon[.]svg)": "http://127.0.0.1:8797" },
  },
  server: {
    port: 5173,
    // Locale initialization runs before the API module (which imports i18n).
    proxy: { "/settings/ui-lang": "http://127.0.0.1:8797" },
    fs: { allow: studioResources },
  },
  define: { __APP_VERSION__: JSON.stringify(appVersion) },
});
