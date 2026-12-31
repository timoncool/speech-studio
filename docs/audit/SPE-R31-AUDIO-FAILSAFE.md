# SPE-R31 — отказ обновления audio.cpp

**Вердикт: проверка неполная.** При чтении пути установки не найдено оснований менять рабочий код. Сборка остановилась до запуска тестов; результат на установленной Speech не подтверждён.

## Сценарии и ожидаемые результаты

Тест `audiocpp_update_preserves_the_installed_generation_until_commit` устанавливает через `fetch_plan` два локальных ZIP с разными байтами программы и DLL. После восстановления проверяет содержимое обоих файлов, выбор в active.json и соответствие установки пину через `TransferPlan::intact`.

| Сбой | Проверяемое поведение |
| --- | --- |
| Обрыв: усечённый .part с отметкой о завершении единственного блока | size_mismatch, удаление негодного кэша, прежняя установка цела |
| Изменён один байт ZIP без изменения размера | hash_mismatch до публикации, прежняя установка цела |
| Недостаток места до загрузки | check_space отклоняет запрос на 1 ЭиБ с disk_space без выделения места |
| StorageFull при финальной проверке после замены | Возвращаются прежние файлы и выбор; проверенный ZIP остаётся для повтора |
| Повтор без подмены кэша | Установка завершается, .part удалён, двукратное восстановление сохраняет новую версию |

Подпись проверяется у каталога, а не у ZIP. Имеющиеся тесты `one_changed_byte_breaks_the_signature` и `refresh_preserves_snapshots` проверяют отказ и сохранение снимков. В components/channel.rs проверка Loaded::verified предшествует публикации. В speech-setup/src/transaction.rs восстановление откатывает только Applying, для Committed удаляет рабочие данные.

Тест моделирует состояние кэша и позднюю ошибку, а не сетевой разрыв, физическое заполнение диска или аварийное завершение процесса. Настоящий движок не запускался.

## Команды и вывод

- `cargo test -p speech-server` — два запуска, оба код 1. При повторе: `error: failed to run custom build command for `onig_sys v69.9.3``, `error: failed to run custom build command for `aws-lc-sys v0.47.0``; `error occurred in cc-rs: command did not execute successfully (status code exit code: 1104)` (lib.exe).
- `frontend/node_modules/.bin/tsc.cmd -p frontend/tsconfig.app.json --incremental false` — 0, без вывода.
- `git diff --check` — 0, без вывода.
- `node "$env:AGENT_SUPERVISOR_ACCEPTANCE_CLI"` — 1, `"passed":false`, у tsc `"exit_code":null`, `spawn failed: spawn EPERM`. Второй шаг не выполнен CLI. Повышение прав: `Rejected("approval request failed")`.
