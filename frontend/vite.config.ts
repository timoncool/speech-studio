import { defineConfig, searchForWorkspaceRoot } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

// Единый источник версии — tauri.conf.json (бампается при релизе). Прокидываем в бандл как __APP_VERSION__.
const appVersion = JSON.parse(readFileSync(new URL("../desktop/src-tauri/tauri.conf.json", import.meta.url), "utf-8")).version;

// https://vite.dev/config/
export default defineConfig({
  plugins: [react(), tailwindcss(), {
    name: "acting-editor-entry",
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
  server: {
    port: 5173,
    fs: { allow: [searchForWorkspaceRoot(process.cwd()), fileURLToPath(new URL("../CHANGELOG.md", import.meta.url))] },
  },
  define: { __APP_VERSION__: JSON.stringify(appVersion) },
});
