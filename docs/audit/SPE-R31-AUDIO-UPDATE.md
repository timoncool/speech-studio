# SPE-R31 — обновление audio.cpp без переустановки Speech

**Статус: проверка заблокирована.** Запуск сценария на чистой сборке не подтверждён.
Фактически установленных файлов нет, SHA до/после реальной установки не измерены.
Бинарники и веса не скачивались.

## Сценарий Windows x64

Встроенный каталог `docs/components/1/components.json` содержит ревизию 1.
Для `audiocpp-cpu@windows` указан server-b257ecbf, архив 23 394 709 байт,
SHA-256 `3264e9ec94c41e85ca3733422c98e2a49152e79d8c15b3fb71278215d291b62e`.
Второй производственной версии в этом каталоге нет. `setup::manifest()`
регистрирует преобразование для speech-setup; подпись проверяет модуль components.

Добавлен тест `signed_cpu_audio_upgrade_survives_recovery_and_rejects_substitution`.
Вместо сетевых поставок используются два подписанных тестовым ключом каталога
и два ZIP в локальном кеше. Это не релизы audio.cpp: содержимое EXE — три байта
`old` или `new`, без запуска движка. Ключ RFC 8032 доверен только тестовому
хранилищу. Тест требует отказа производственной проверки для обеих подписей.

1. Временный профиль без движка, контрольный файл `models/unrelated.gguf`.
   Принять ревизию 2 и установить только CPU через TransferPlan и fetch_plan.
2. Принять ревизию 3. Изменить один байт ZIP без изменения размера.
   Ожидается `hash_mismatch`, прежние EXE и квитанция остаются побайтно прежними.
3. Установить корректный ZIP. После каждой установки выполнить восстановление
   транзакций и открыть каталог заново. Проверить ревизию, целостность плана,
   байты EXE, идентичность файла весов и его содержимое.

Ожидаемые файлы: `tools/audiocpp-cpu/audiocpp_server.exe` и квитанция
`tools/audiocpp-cpu/_server.zip.json`. SHA-256 **тестовых данных**, не результаты прогона:

| Данные | До обновления (2) | После (3) |
| --- | --- | --- |
| ZIP | `533900db9952772aaf8d981c2668b698e0fcb1bb69caaa9bcdc8ba898fc5f53f` | `50764fb9bf51d2a3b782c66b32dacd001227049a74dcb1a7176714dff216e9dd` |
| EXE | `cba06b5736faf67e54b07b561eae94395e774c517a7d910a54369e1263ccfbd4` | `11507a0e2f5e69d5dfa40a62a1bd7b6ee57e6bcd85c67c9b8431b36fff21c437` |

## Команды и вывод

- `cargo test -p speech-server` — 1, сборка остановилась до тестов:
  `warning: build failed, waiting for other jobs to finish...`.
  Для повторного запуска после добавления теста код выхода и вывод не сохранились:
  `Unable to store "run". Only plain serializable objects can be stored.`
- `cargo check -p speech-server` — 1, error: failed to run custom build command for `aws-lc-sys v0.47.0`,
  `error occurred in cc-rs: command did not execute successfully (status code exit code: 1104)` (lib.exe).
- `node "$env:AGENT_SUPERVISOR_ACCEPTANCE_CLI"` — 1, `"passed":false`,
  `spawn failed: spawn EPERM` на первом шаге, `"exit_code":null`. Второй шаг не запускался.
- `frontend/node_modules/.bin/tsc.cmd -p frontend/tsconfig.app.json --incremental false` — 0, без вывода.
- `git diff --check` — 0, без вывода.

Дефекты рабочего кода не подтверждены. Добавлена связная проверка установки,
подмены и повторного открытия; существующие `one_changed_byte_breaks_the_signature`
и `signatures_bind_exact_catalogues` проверяют изменение каталога и чужую подпись.
Нужен успешный прогон Rust на Windows и отдельная проверка двух реальных поставок.
