# SPE-R31 — Live, локальный помощник и MCP

Статус: частично проверено. При продолжении найден исходный протокол
`D:/Projects/TEMP/superpowers/speech-studio/2026-12-29-recovery/1231-agent106-85.md`.
Роли, тексты и интервалы взяты из синтетического снимка
`D:/Projects/TEMP/_rtest/speech1231-agent106/mcp-before.json`.

## Сценарий и отмена

Добавлен изолированный тест `mcp_agent_edits_one_of_twenty_lines_and_reopens_the_project`.
Тест запускает два отдельных процесса тестового бинарника с одним временным
корнем. В первом из 20 размеченных реплик для 10 ролей собирается проект
через from_cues (без повторного импорта SRT, с новыми id блоков).
Клиент отправляет JSON-RPC через роутер приложения на `/mcp?profile=full`:
initialize, project_get, project_update. В реплике Анны 2–6 с «но дверь»
заменяется на «а дверь», ревизия должна измениться с 3 на 4. Во втором
процессе project_get сверяет все главы и cast с ожидаемым снимком.
journal_get до и после перезапуска должен вернуть одну и ту же запись
agent/update/project с именем проекта. Это не проверка undo/redo или аудио.

Затем через MCP запускается project_cast_characters с llm_provider=agent,
локальный HTTP-обработчик принимает запрос модели. В двух прогонах
job_cancel вызывается при ожидающем запросе первого или второго прохода.
После cancelling ответ через assistant_request_answer (на втором проходе
с пометкой «спокойно») должен получить isError=true. Проверяются cancelled,
пустая очередь, неизменность полного ответа project_get и ревизия 4 на диске.
Это ожидаемые результаты теста, а не свидетельство его прохождения.

Для b5066db47 проверен код теста
`cast_cancel_retracts_only_its_model_request_and_preserves_the_book`.
До отправки запроса ожидается HTTP 409. При отмене на первом и втором
проходах проверяются статус cancelled, отказ принять поздний ответ,
исходная ревизия и полное равенство книги с диска. Соседний запрос
остаётся доступным. Контроль без отмены ожидает done, Alice, calm и +1.
Это статическая проверка: запуск 42 проверок не подтверждён.

## Команды и вывод

- `cargo test -p speech-server` — три запуска, включая повтор с уточнённым
  сценарием, код 1 до выполнения тестов.
  Первый: ошибка сборки aws-lc-sys v0.47.0
  и аналогично для onig_sys v69.9.3; `error occurred in cc-rs: command did not execute successfully (status code exit code: 1104)` (lib.exe).
  Отдельный запрос запуска вне песочницы: `Rejected("approval request failed")`.
- `npm.cmd --prefix frontend test -- --pool=threads` — код 1:
  `Test Files  2 failed | 319 passed (321)`, `Tests  6 failed | 3939 passed | 1 skipped (3946)`.
  В списке падений нет тестов Live, MCP или помощника. В actingEditorBridge:
  `Error: EPERM: operation not permitted, mkdtemp 'D:\Projects\TEMP\_as\tmp\acting-editor-XXXXXX'`.
  В cueEdits пять падений: `TypeError: Cannot read properties of null (reading 'value')`
  и `TypeError: Cannot read properties of null (reading 'type')`.
- `frontend/node_modules/.bin/tsc.cmd -p frontend/tsconfig.app.json --incremental false` — код 0, без вывода.
- `git diff --check` — код 0, без вывода.
- `node "$env:AGENT_SUPERVISOR_ACCEPTANCE_CLI"` — код 1, `"passed":false`,
  для tsc `"exit_code":null`, `spawn failed: spawn EPERM`. До второго шага
  контракт не дошёл. Запрос на запуск вне песочницы: `Rejected("approval request failed")`.

Дефект в рабочем коде целевого сценария не подтверждён; поведение приложения
не менялось. Для закрытия проверки нужен успешный запуск Rust-тестов.
