# Приёмка Speech — support258.csv (2026-12-29-recovery)

Import-Csv, UTF-8, разделитель «;», Проект = Speech. Сверены ID, UI и краткое требование каждой строки: 241 = 11 содержательных + 20 пустых + 210 not-ui. Непустых 221, не 39. Номера ниже — **после фильтра**, от 1; ключ для исходной таблицы — ID без SPE-. OK относится к указанному коду и сценариям frontend, не к реальному WebView, Rust или установленной сборке. DOM проверяет события, классы и состояние при заданных размерах, не геометрию, речь диктора или системные окна.

**Статус прогона:** OK ниже означает статическую сверку реализации и текста теста, не зелёный прогон. В этом worktree npm не нашёл исполняемые eslint и vitest. Повторить обе проверки после восстановления подключённых зависимостей; в первую очередь проверить фокус отчёта при занятом запросе и после закрытия.

## Содержательные UI

| № / ID | Вход → потребитель → результат | Контрпример и свидетельство |
|---|---|---|
| 1 UX-HELP | OK: кнопка до/после ready → TopBar → HelpModal, фокус на закрытии, текст и таблица в отдельных именованных областях прокрутки | helpViewport: 375×812@150, 1440×900@100/150, прямой и обратный Tab, Esc из статьи, мышь, касание фона, возврат фокуса. Перекрытие монитора проверить в окне. |
| 19 PR-003-UI | OK: версия оболочки → appVersion() → TopBar, AboutSection, ссылка ErrorNote с одной версией | appVersion: смена без перезагрузки, неверное значение или web → версия сборки; URL и storage не подменяют её. |
| 29 SEAM-EDITOR | OK: модель и playback ProjectEditor → renderEditor(model) в EditorView → команды на выбранных строках | editorMenu: клавиатура, Esc и возврат фокуса, край окна при 150%, удалённая цель не действует. |
| 31 FK-003-I18N | OK: 8 ключей × 6 языков fk003.json → additions → RecognitionAdvisory в QualityReport → переход к блоку и дублю | localeAdditions: неполный набор отклонён; qualityRecognitionEditor: раскрытие скрытой фильтром строки, поздний ответ не переносится в другую книгу. |
| 35 DEBT-CJK | OK: смешанные слова → transcriptParts, split/merge → Transcript без лишних пробелов и со временем исходного слова | transcriptCjk: скрытая строка, повтор, нетаймированный разрыв, поиск, Shift+pointerdown, ArrowRight; нет вымышленных токенов. |
| 38 FK-006-FTL | OK по коду: VoiceEditor → voiceTranscribe/voiceRefSelect → voices/api.rs, app/asr.rs и reference_asr.ftl → сообщение о выборе ASR | ID неизвестен, язык не определён, нет совместимой модели, недоступен ручной выбор с engine/lang; reference_asr_tests::loader_matches_all_28_local_forms (6 языков и tr), не запускался. |
| 53 DEP-UI | OK по lock: i18next 27.2.17, react-i18next 18.0.5, lucide-react 1.96.0, zustand 5.1.1 → настройки и справка → локализованные элементы остаются управляемыми | settingsViewport: фокус при смене масштаба и высоте 320, Esc; helpViewport: шесть языков; localeAdditions: офлайн. Иконки и сохранность настроек установленной версии требуют main. |
| 93 HUB-PRIVACY | Исправлено: черновик → ProblemReportDialog → отдельные public и technical; длинная строка, кнопки и прокрутка ограничены слоем. При замене кнопки фокус больше не уходит за окно | problemReportDialog: три вида × шесть языков, 4096 символов без пробелов, согласие не теряет фокус, mousedown не подтверждает, отказ сохраняет ввод; reportPreview: GitHub без журнала. app/hub/report_tests.rs: сверка тела, подмена и агент — только чтение кода. |
| 163 REPORT-REOPEN | Исправлено: AboutSection → useEscapeLayer с корнем отчёта → фокус внутри и обратно на кнопку запуска при каждом закрытии | problemReportDialog: 375×812@150 и 1440×900@100/150, Tab/Shift+Tab, два открытия, согласие и токен сброшены; Esc скрытого окна получает родитель, при запросе не закрывается ни один слой. |
| 213 PR-080-UI-I18N | OK: ошибка чтения/записи → studioHub → PrivacySection → локализованный alert и явный повтор | hubPrivacy: offline, неполный ответ, отказ opt-in; неподтверждённое согласие не показывается включённым. |
| 214 PR-070-UI-STATUS | OK: запуск Fish → AudioTools / BatchStatus → running, done, cancelled в status, ошибка в alert с --color-bad | fishBatch и fishBatchLocales: HTTP/SSE отказ сохраняет ввод, поздний ответ после отмены не заменяет повторный запуск. |

## Расхождения разметки и дополнительные пользовательские пути

Пустое поле и not-ui не исключают видимый результат. Ниже сопоставлены смежные сценарии, а не выданы повторно серверные задачи. В скобках — свидетельства и отрицательные случаи.

| № | Вход → потребитель → результат и ограничение |
|---|---|
| 2, 191 | OK: экспорт → FileActions → сохранение/показ файла (exportFileActions: ошибка HTTP видна, отмена нейтральна, Esc сначала закрывает меню). ОС и защита оригинала вне DOM. |
| 5, 171–172 | OK: номер карты → deviceTargets → план до подтверждения, действующая карта отдельно (deviceTargets: одинаковые имена, ordinal 0 ≠ 5, busy/offline не меняют выбор). |
| 6, 71, 174 | OK: recordStop → VoiceRecorder → имя и предупреждение вместо потери записи; поздний ASR → VoiceEditor → ручная правка сохранена (voiceEditRace, включая пустую строку). |
| 43, 188 | OK на входе UI: оболочка → appVersion → см. 19; время инъекции в Live не измерялось. |
| 46, 210 | OK на границе клиента: каталог → панель Ассистента → подтверждённый получатель и отдельная история (assistantProvider: старый каталог и 409 не ведут к повторной отправке другому адресату). SSE tool loop сервера не проверялся. |
| 54, 105–106, 173, 241 | OK: выбор маршрута → ProfileSlot, modelRoutes → разрешённые параметры /engine/select (profileSlots: другой backend, исчезнувший обработчик и старая схема не получают подтверждения). |
| 57, 190 | OK: корпус → ProjectsHome → создание только после выбора (projectCorpusPicker: bad_project сохраняет черновик, поздний ответ игнорируется). |
| 72, 81 | OK на границе UI: пакет → ProjectsHome → импорт до открытия (personalArchive: смена проекта отбрасывает поздний результат; выборка приватных данных внутри ZIP не проверялась). |
| 85–87 | OK: вхождение → ipaAnnotations → ручная перепривязка; смешанное выделение → useSpeechProject / ipaClone → одно дублирование и восстановление выделения (ipaDelivery, ipaClone: устаревшая заметка не переносится как действующая). |
| 90–92, 187 | Область экспорта → ExportDialog → выбор частей; сетевой режим → PrivacySection → независимые согласия (hubPrivacy: поздняя лента после отзыва отброшена). Публикация частей и фоновый updater вне клиента. |
| 94–95 | OK: подсказка QC → ReferenceBleed → сравнение двух интервалов без изменения вердикта (referenceBleed: нет подстановки после 404); импорт → BookRemovals → контекст удалений (bookRemovals). |
| 97–100, 104 | OK на стороне Listening: выделение → CompareAsr, SubtitleBounds, SpeakerBoundary, RegionEffect, ProcessPreview → варианты и предпросмотр отдельно от исходника (compareAsr, subtitleBounds, speakerBoundary, regionEffect, listenProcessPreview). Не доказательство качества ASR или обработки звука. |
| 156 | OK: длина → blockOptions → block_chars для книги и файлов (fileBlockLimit: отключённый лимит не отправляется, неверный не принимается). |
| 157–159, 236 | Статус очереди → ModelsSection → действия установки (setupRequirements, lint). FIFO и MCP не переоценивались как отдельная задача 84-UI. |
| 160–162 | OK: профиль → редактор MCP → подтверждённая замена (mcpProfiles: Esc отменяет, конфликт не затирает); сеанс → архив Live → явное сохранение (talkArchive: устаревшая ревизия не проходит). |
| 178 | Повторный запуск, shortcut, диалоги и отмена updater — пользовательские проверки desktop, хотя пометка not-ui. Не считать принятыми по тестам React. |
| 181, 223, 240 | OK: настройка → ActingModeSetting → отдельный явный restart (actingModeSetting: клавиатура, длинные подписи, неизвестный владелец и закрытие во время flush блокируют запуск). Загрузка модуля standalone не проверялась. |
| 183, 235 | OK: явная диктовка → FieldDictation / blockDictation → текст поля (fieldDictation: нет запуска на защищённом поле; blockDictation: ошибка сессии видна). |
| 201 | Ответ Fish → AudioTools → см. 214; реальная CUDA не запускалась. |
| 205 | OK: задание voxr → voxTrainingRuns → запуск и история (voxTrainingRun: потеря устройства, поздняя отмена, без автоповтора). |
| 234, 238 | Строки шкалы → ProjectTimeline → расчётный интервал помечен отдельно от озвученного; замена записи → обновление источника (timelineMedia: одинаковое имя не доказывает идентичность). Точность прогноза и байты сервера не проверялись. |

## Контроль полноты

Индекс просмотренных требований в порядке Speech. Для остальных ID отдельного обязательства изменить React из краткого требования не следует: результат задаётся форматом, обработкой данных, API/MCP, движком, платформой, сборкой либо проверкой зависимостей. Это не отметка о прохождении таких работ. Группы по исходному UI, номера соответствуют таблицам выше.

**Пусто (20)**

- 72 FK-017-PACK; 85 FK-051-API; 87 FK-052-API; 106 MODEL-SYNTH; 107 MODEL-TINYASR-PACK; 135 PR-051-MCP
- 136 PR-052-MCP; 171 DEVICE-PACKAGES; 172 DEVICE-API; 173 MODEL-SLOT-CORE; 205 LORA-VOX-API; 233 VERIFY29-MODEL-SLOT-SOURCE
- 234 VERIFY29-PACE; 235 QA29-LINT-DICTATION; 236 QA29-LINT-SETUP; 237 RECHECK29-FK-004-SERVER; 238 RECHECK29-STUDIO-RENDER-ID; 239 RECHECK29-QUEUE-MODEL-SELECTION
- 240 FK-033-RESTART; 241 MODEL-ROUTE-PARAMS

**not-ui (210)**

- 2 MODEL-WAV-SAFE; 3 PR-023; 4 PR-013; 5 DEVICE-CARDS; 6 PR-067-MIC; 7 PR-068-A
- 8 PR-011; 9 LORA-VOX-CLI; 10 PR-017-A; 11 MCP-JOURNAL; 12 UP-03A; 13 PR-004-A
- 14 UP-01; 15 LINUX-GST; 16 MCP-D; 17 PR-020; 18 76-PAIR; 20 PR-010
- 21 COMPAT-SUMS; 22 PR-025; 23 PR-065-A; 24 LINUX-DISPLAY; 25 SEAM-FTL; 26 SEAM-JOBS
- 27 FK-007-PICK; 28 UP-04A; 30 PR-002; 32 PR-010-CONTRACT; 33 P0E; 34 PR-065-B
- 36 PR-020-PROJECTION; 37 FK-030; 39 UP-02A; 40 COMPAT-YTDLP; 41 PR-005-A; 42 FK-073
- 43 PR-003-B; 44 SEAM-API; 45 PR-010-FLOOR; 46 90-MODELS; 47 DEBT-FP16; 48 DEBT-TCPP
- 49 DEP-BASE; 50 DEP-LIBRARY; 51 DEP-TRANS-NPM; 52 DEP-TRANS-RUST; 54 ENGINE-CAPS; 55 FK-005-KEYS
- 56 FK-007-CACHE; 57 FK-008-API; 58 FK-009-SEED; 59 FK-010-READ; 60 FK-010-STAGE; 61 FK-010
- 62 FK-011-CLAIMS; 63 FK-011-PROJECTS; 64 FK-011-VOICES; 65 FK-011; 66 FK-013-SNAPSHOT; 67 FK-013
- 68 FK-014-PLAN; 69 FK-014; 70 FK-015; 71 FK-016; 73 FK-018-EVENTS; 74 FK-018-WIRE
- 75 FK-019-WRITE; 76 FK-024-TEXT; 77 FK-027; 78 FK-032-DOC; 79 FK-032-STATE; 80 FK-032-STORAGE
- 81 FK-032; 82 FK-033-LEASE; 83 FK-036-MAP; 84 FK-040-MEDIA; 86 FK-051-NOTES; 88 FK-062-STATUS
- 89 FK-065; 90 FK-070-PARTS; 91 FK-070-SCOPE; 92 FK-071-POLICY; 94 IDEA-02; 95 IDEA-04
- 96 IDEA-06-ORIGIN; 97 IDEA-07; 98 IDEA-08; 99 IDEA-09; 100 IDEA-10; 101 IDEA-13
- 102 LIVE-GATE; 103 LIVE-TURN; 104 MODEL-LISTEN-OPS; 105 MODEL-ROUTE; 108 P0A; 109 P0B
- 110 PIN-GATE; 111 PR-004-B; 112 PR-012-A; 113 PR-012-C; 114 PR-017-B; 115 PR-018-A
- 116 PR-018-B; 117 PR-018-C; 118 PR-019-A; 119 PR-019-B; 120 PR-020-SCOPE; 121 PR-020-TAKE
- 122 PR-022-BATCH; 123 PR-024-API; 124 PR-024-CAST; 125 PR-027-B; 126 PR-027-C; 127 PR-028-A
- 128 PR-029-A; 129 PR-040; 130 PR-041; 131 PR-042; 132 PR-043; 133 PR-050-MCP
- 134 PR-050; 137 PR-053-MCP; 138 PR-053; 139 PR-055; 140 PR-060-B; 141 PR-060-C
- 142 PR-060-D; 143 PR-060-E; 144 PR-061-A; 145 PR-062-A; 146 PR-064; 147 PR-072-A
- 148 PR-072-B; 149 PR-072-C; 150 PR-073-A; 151 PR-073-B; 152 36-REPAIR; 153 37-QC
- 154 76-OWNER; 155 78-96-PATH; 156 82-FILE; 157 84-API; 158 84-MCP; 159 84-QUEUE
- 160 89-CUSTOM; 161 91-ARCHIVE; 162 91-POLICY; 164 UP-02C; 165 UP-03B; 166 UP-04B
- 167 UP-05B; 168 UP-06; 169 UP-10; 170 DEVICE-VULKAN; 174 PR-067-A; 175 PR-021
- 176 UP-02B; 177 DEP-ARCHIVE; 178 DEP-TAURI; 179 DEP-TOOLING; 180 FK-005-TIME; 181 FK-033-SETTINGS
- 182 FK-066; 183 IDEA-15; 184 PR-027-A; 185 PR-041-MCP; 186 DEP-LIBRARY-CHECK; 187 PR-080-A
- 188 PR-003-A; 189 PR-060-A; 190 FK-008-CORPUS; 191 PR-044-HOST; 192 FK-064; 193 FK-066-MEDIA
- 194 PR-012-B; 195 PR-022; 196 PR-024; 197 PR-026-A; 198 PR-026-B; 199 PR-035-SERVER
- 200 DEP-TOKENIZERS-CHECK; 201 PR-070-SETUP; 202 PR-002-GATE; 203 LORA-VOX-DATA; 204 LORA-VOX-FORMAT; 206 LORA-VOX-PROCESS
- 207 LORA-VOX-PROFILE; 208 PR-041-A; 209 PR-066-A; 210 90-LOCAL; 211 LINUX-LR; 212 DEP-RUNTIME-CONTRACT
- 215 FK-010-STREAM; 216 PR-073-PREVIEW; 217 FB2-XML-DECL; 218 SEED-QC-SCOPE; 219 AB-MODEL; 220 RENDER-IDENTITY
- 221 ACX-LOCALE; 222 DICT-VOICE-CACHE; 223 ACTING-STANDALONE; 224 CLOUD-TAKE-ORIGIN; 225 OWN-FRAGMENT-EXPORT; 226 102-YO
- 227 099-GRID; 228 101-PAIR; 229 D1-STREAM29; 230 D1-STUCK29; 231 UP-DRAMA29; 232 102-SAVE
