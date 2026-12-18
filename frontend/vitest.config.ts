import { defineConfig } from "vitest/config";
import { fileURLToPath } from "node:url";
import { searchForWorkspaceRoot } from "vite";

const changelog = fileURLToPath(new URL("../CHANGELOG.md", import.meta.url));

export default defineConfig({
  server: {
    fs: { allow: [searchForWorkspaceRoot(process.cwd()), changelog, changelog + "?raw"] },
  },
  test: { environment: "happy-dom", include: ["tests/**/*.test.ts"], setupFiles: ["tests/setup.ts"] },
});
