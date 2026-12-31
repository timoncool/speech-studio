# SPE-R31-HUB-FACTS — 31.12.2026

**Вердикт: частично подтверждено.** Проверены локальный код Speech Studio и тесты интерфейса. Получение данных сервером, корректность суточной разбивки скорости и установка обновления не подтверждены.

## Факты и дефекты

- В speech-server GPU при запуске — vendor, диапазон VRAM, compute и backend по доступности CUDA 13. Последний не доказывает исполнение. В app/hub/device.rs фактический backend передаётся отдельно через computes_on; имена моделей берутся из распознавания и принятых фраз TTS, не из изменения настроек. В engines/asr.rs и engines/tts_host.rs источники — наблюдения сессии и движка. Для смешанного или неизвестного устройства синтеза скорость не публикуется. Отдельного идентификатора версии бинарника движка в Work::report нет.
- **Открытый дефект:** две однородные задачи одной модели за день, одна CPU и другая CUDA, попадают через worked_on в одну запись скорости. Последний gpu.active не различает их. В d165120 для этого есть worked_on_backend и ключ с backend. Для исправления нужны синхронная смена pin в speech-server и speech-setup, оба Cargo.lock (вне разрешённых путей), передача подтверждённого устройства в worked_on_backend и проверка группировки на сервере. Pin не менялся.
- Диагностика: reports.rs сверяет тело с предварительным просмотром и разрешением перед отправкой, срок снимка 300 с. Исправлен отдельный канал setup_failure: простое разбиение могло включить логин или query при URL без пути. Теперь берётся только host разобранного HTTP(S) URL, без порта, пользовательских данных, пути и параметров.
- Уведомления: studioHub.ts проверяет разрешение новостей, дедуплицирует shown, не отправляет clicked без телеметрии. Тесты hubNotices, hubModalOwner, hubPrivacy, problemReportDialog и reportPreview не входят в список падений.
- Доставка приложения идёт через Tauri, а не через событие Hub: цель update открывает раздел about. В desktop/src-tauri/src/lib.rs вне standalone автоматическая проверка требует automatic_update_permit, проверка обёрнута в permit.run, установка вызывает download_and_install. Это статическая проверка, без сети и запуска установщика.

## Команды и вывод

Из корня рабочего дерева:

- `rg -n "studio-hub-client" Cargo.lock desktop/src-tauri/Cargo.lock` — 0, оба фиксируют 096595d4c4b9ac07dcc5221d79aaa41b4667c36e.
- `git -C ../../../music-studios/studio-hub-client diff --stat 096595d4 d165120` — 0, «3 files changed, 69 insertions(+), 7 deletions(-)». Просмотр diff src/lib.rs и src/state.rs подтвердил добавление backend.
- `git -C ../../../music-studios/studio-hub diff --stat ecb5851 master -- src/server/stats.ts` — 1, «fatal: bad revision 'ecb5851'». Текущая ветка art/deploy-reports-1 не заменяет указанный снимок. 52+36 внешних тестов не запускались: команды не разрешены.
- `npm.cmd --prefix frontend test -- --pool=threads` — 1, «2 failed | 319 passed (321)», «6 failed | 3943 passed | 1 skipped (3950)». actingEditorBridge: «Error: EPERM: operation not permitted, mkdtemp 'D:\Projects\TEMP\_as\tmp\acting-editor-XXXXXX'»; cueEdits: «TypeError: Cannot read properties of null (reading 'value')».
- `cargo test -p speech-server` — 1, «error: failed to run custom build command for `aws-lc-sys v0.47.0`», также onig_sys, «error occurred in cc-rs: command did not execute successfully (status code exit code: 1104)». До тестов не дошло.
- `frontend/node_modules/.bin/tsc.cmd -p frontend/tsconfig.app.json --incremental false` — 0, без вывода.
- `git diff --check` — 0, без вывода.
- `node "$env:AGENT_SUPERVISOR_ACCEPTANCE_CLI"` — 1, «passed»: false, «spawn failed: spawn EPERM» на tsc, exit_code: null. Запуск с расширенными правами отклонён: «approval request failed». Прямые проверки выше не заменяют подтверждение приёмки.
