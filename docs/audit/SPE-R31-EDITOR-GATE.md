# SPE-R31 — редактор, 1231-editor85

**Частичная проверка: повтор по сохранённым ответам MCP, не новый запуск сервера.**
Источник: D:/Projects/TEMP/superpowers/speech-studio/2026-12-29-recovery/1231-editor85.md,
данные Speech Studio 0.7.0 в D:/Projects/TEMP/_rtest/speech1231-editor85/.
Разрешённые команды не включают запуск и остановку speech-server, вызовы MCP или
генерацию речи. Для полного допуска нужен новый прогон на текущем сервере с Qwen3-TTS CPU.
Ниже проверены данные прежнего прогона и текущие функции редактора activeTake и patchReviewedBlock.

## Шаги и результаты

1. qtakes1: Анна → vivian, Борис → ryan, активны первые дубли с seed 42.
   qpredict: включено правило castle85 для ru/vivian, замок → за́мок (U+0301).
   Это проверка хранения, не произношения.
2. qtakes2 и qrestart: глубокое равенство после первого перезапуска (rev 20).
   У Анны активен второй дубль с seed 83, у Бориса первый, оба ready.
   qpredict и qpostdict совпадают целиком.
3. На копии блока из qrestart выбрал active=1 через patchReviewedBlock.
   Блок совпал с qrestored (rev 21): при параметрах второго дубля первый stale.
   После снятия локальных параметров в записи qready снова действует seed 42.
4. qready и qfinal совпали целиком после второго перезапуска (rev 22).
   Активны 1 и 1, оба ready. У Анны сохранились оба дубля, у Бориса весь блок
   идентичен qtakes1 на каждом шаге. entries в qfinaldict совпали с qpredict.
5. Проверены сигнатуры fLaC и заново вычислены SHA-256. Множества для оригиналов,
   agent-files, files-pre и files-final совпали; три разных файла:

| Файл | SHA-256 |
|---|---|
| 62c6688b07-1.flac | EE54FB306DF68D2CEBF848C5F2D5B83825FDD58CCFADAE5623DD8B62A2CBCDB8 |
| 62c6688b07-2.flac | 67D812F990861E90F522CF9460A9F153C1976EAACA8F206994D715DC32BEB880 |
| 08eabeb6b9-1.flac | D8D328366D0860F411E95923F8AA7AC73225FA621CF7D46BB32315E77DA14BA3 |

В проверенной части расхождений нет, исправлений нет.

## Команды и вывод

Две попытки `cargo test -p speech-server` завершились с кодом 1 до запуска тестов.
Повторная сборка показала:

```
error: failed to run custom build command for `onig_sys v69.9.3`
error: failed to run custom build command for `aws-lc-sys v0.47.0`
error occurred in cc-rs: command did not execute successfully (status code exit code: 1104):
```

В обоих случаях командой с кодом 1104 был MSVC lib.exe.
Прямые проверки tsc и git diff --check в первом прогоне завершились с кодом 0
без вывода. Они не заменяют приёмку CLI или запуск сервера.

`npm.cmd --prefix frontend test -- --pool=threads` с временным тестом ниже:
оба запуска exit 1. Первый: `10 failed | 3937 passed | 1 skipped` (также firstRunMotion,
`TestTimeoutError: Test timed out in 5000ms.`). Второй, с дополнительной сверкой обоих
списков SHA-256: `2 failed | 320 passed (322)`, `6 failed | 3941 passed | 1 skipped`.
В списке падений второго запуска только actingEditorBridge и cueEdits, не editor85Audit:

```
Error: EPERM: operation not permitted, mkdtemp 'D:\Projects\TEMP\_as\tmp\acting-editor-XXXXXX'
TypeError: Cannot read properties of null (reading 'value')
TypeError: Cannot read properties of null (reading 'type')
```

Эти проверки сборки ESM и импортированных субтитров остаются открытыми.
Приёмка через `node "$env:AGENT_SUPERVISOR_ACCEPTANCE_CLI"`:
`frontend/node_modules/.bin/tsc.cmd -p frontend/tsconfig.app.json --incremental false`
и `git diff --check`. CLI завершился с кодом 1, passed=false:
`spawn failed: spawn EPERM` для tsc (exit_code=null), до git diff не дошёл.

## Воспроизведение на стенде

Временный frontend/tests/editor85Audit.test.ts не входит в постоянный набор,
поскольку зависит от локального архива. Для повтора использовать код ниже и команду npm выше.

```ts
import { readFileSync, readdirSync } from "node:fs";
import { createHash } from "node:crypto";
import { expect, test } from "vitest";
import { activeTake } from "../src/lib/speech";
import { patchReviewedBlock } from "../src/lib/blockEdits";

const root = "D:/Projects/TEMP/_rtest/speech1231-editor85/";
function response(name: string) {
  const { result } = JSON.parse(readFileSync(root + name + ".json", "utf8").replace(/^\uFEFF/, ""));
  expect(result.isError).toBe(false);
  return result.structuredContent;
}

test("editor85: replay", () => {
  const [first, second, restart, restored, ready, final] =
    ["qtakes1", "qtakes2", "qrestart", "qrestored", "qready", "qfinal"].map(response);
  expect(second).toStrictEqual(restart);
  expect(ready).toStrictEqual(final);
  const dictionary = response("qpredict");
  expect(response("qpostdict")).toStrictEqual(dictionary);
  expect(response("qfinaldict").entries).toStrictEqual(dictionary.entries);
  expect(dictionary.entries).toMatchObject([{ id: "castle85", voice: "vivian", lang: "ru",
    enabled: true, find: "замок", say: "за\u0301мок" }]);
  const [anna, boris] = first.chapters[0].blocks;
  for (const project of [first, second, restart, restored, ready, final]) {
    const [a, b] = project.chapters[0].blocks;
    expect(project.cast).toEqual({ Анна: "vivian", Борис: "ryan" });
    expect(project.settings.params.seed).toBe(42);
    expect(b).toStrictEqual(boris);
    expect(activeTake(b)).toMatchObject({ voice: "ryan", n: 1, seed: 42 });
    expect(project.status[b.id].state).toBe("ready");
    expect(project.status[a.id].state).toBe(project === restored ? "stale" : "ready");
    console.log(project._studio_rev, a.active, b.active, project.status[a.id].state);
  }
  expect(activeTake(anna)).toMatchObject({ voice: "vivian", n: 1, seed: 42 });
  const current = structuredClone(restart.chapters[0].blocks[0]);
  expect(current.params.seed).toBe(83);
  expect(activeTake(current)).toMatchObject({ voice: "vivian", n: 2, seed: 83 });
  patchReviewedBlock(current, { active: 1 });
  expect(current).toStrictEqual(restored.chapters[0].blocks[0]);
  expect(activeTake(current)).toStrictEqual(activeTake(anna));
  expect(final.chapters[0].blocks[0].params).toBeUndefined();
  expect(final.chapters[0].blocks[0].takes).toStrictEqual(current.takes);
  expect(activeTake(final.chapters[0].blocks[0])).toStrictEqual(activeTake(anna));
});

test("editor85: FLAC", () => {
  const digest = (path: string) => {
    const bytes = readFileSync(root + path);
    expect(bytes.toString("ascii", 0, 4)).toBe("fLaC");
    return createHash("sha256").update(bytes).digest("hex");
  };
  const folder = "workspace/c16b965fa7/takes/";
  const hashes = ["62c6688b07-1", "62c6688b07-2", "08eabeb6b9-1"].map(id => digest(folder + id + ".flac"));
  console.log(hashes);
  expect(new Set(hashes).size).toBe(3);
  for (const snapshot of ["files-pre", "files-final"]) {
    const files = JSON.parse(readFileSync(root + snapshot + ".json", "utf8").replace(/^\uFEFF/, ""));
    expect(files.map((file: { Hash: string }) => file.Hash.toLowerCase()).sort()).toEqual(hashes.sort());
  }
  expect(readdirSync(root + "agent-files").filter(file => file.endsWith(".flac"))
    .map(file => digest("agent-files/" + file)).sort()).toEqual(hashes.sort());
});
```
