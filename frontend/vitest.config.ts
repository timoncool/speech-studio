import { availableParallelism } from "node:os";
import { defineConfig } from "vitest/config";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { searchForWorkspaceRoot } from "vite";

const pkg = JSON.parse(readFileSync(new URL("./package.json", import.meta.url), "utf8")) as { version: string };

export default defineConfig({
  // WhatsNew imports the release notes from the repository root, just as in vite.config.ts.
  server: {
    fs: { allow: [searchForWorkspaceRoot(process.cwd()), fileURLToPath(new URL("../CHANGELOG.md", import.meta.url))] },
  },
  // vite.config.ts задаёт эту константу при сборке; без неё тесты падают с ReferenceError.
  define: { __APP_VERSION__: JSON.stringify(pkg.version) },
  test: {
    environment: "happy-dom",
    include: ["tests/**/*.test.{ts,tsx}"],
    setupFiles: ["./tests/setup.ts"],
    // Динамический импорт половины приложения в beforeAll не укладывается в дефолтные 10 c при 20+ воркерах.
    hookTimeout: 30000,
    // On large shared build hosts, a fork per CPU starves DOM timers during cold imports.
    // CLI --maxWorkers remains available for dedicated hosts.
    maxWorkers: availableParallelism() >= 20 ? "25%" : undefined,
  },
});
