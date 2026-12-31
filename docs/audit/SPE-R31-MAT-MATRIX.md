# SPE-R31-MAT-MATRIX — Mat-TTS v3

**Установленное приложение: 0 из 6 сценариев выполнено.** Это проверка
исходников, не протокол успешного синтеза. Правила запуска запрещают
прогоны моделей, а список разрешённых команд не содержит запуска приложения
или запросов к его API. Версия установки, фактический процесс, состав
библиотеки голосов и наличие CAM++ не установлены.

## Матрица

В [каталоге](../../crates/speech-engines/src/catalog.rs#L128) для
`mat-tts-v3` указан только `ru`, нет именных пресетов, голос необязателен,
клонирование — по тембру. Поэтому строки — варианты генерации и работы
с одним контрольным WAV, а не шесть именных голосов. Значения параметров:
[matChoices](../../frontend/src/lib/speech.ts#L112). Для каждого доступного
WAV из библиотеки нужно повторить строки 4–6. По [matWav](../../frontend/src/lib/engines.ts#L19)
допустим непустой WAV длительностью от 3 до 10 секунд включительно, не
пресет. [VoicePicker](../../frontend/src/components/speech/VoicePicker.tsx#L63)
исключает повреждённые записи и требует готовности Mat и CAM++.
При передаче WAV без проверенного CAM++ хост до отправки запроса возвращает
`Mat-TTS cloning requires verified CAM++` (по коду, не результат прогона).
`auto` в строке 4 — режим
референса, не второй язык.

| № | Язык | Источник | Параметр | Синтез | Длительность аудио, с | Ошибка движка |
|---|---|---|---|---|---|---|
| 1 | ru | Без WAV | gender=any | Не запущен | Не измерена | Нет данных |
| 2 | ru | Без WAV | gender=male | Не запущен | Не измерена | Нет данных |
| 3 | ru | Без WAV | gender=female | Не запущен | Не измерена | Нет данных |
| 4 | ru | WAV + CAM++ | ref_mode=auto | Не запущен | Не измерена | Нет данных |
| 5 | ru | WAV + CAM++ | ref_mode=speaker_only | Не запущен | Не измерена | Нет данных |
| 6 | ru | WAV + CAM++ | ref_mode=always_ref | Не запущен | Не измерена | Нет данных |

Контрольный ввод из [теста хоста](../../crates/speech-server/src/engines/tts_host.rs#L2826):
«На воротах висел зам+ок. За рекой начинался лес.», fixed seed 42, темп 1.
Длительность считать по числу аудиокадров и частоте результата (ожидается
24 000 Гц), а не по времени ожидания ответа.

## Путь по коду

Установка весов и запуск сервера — разные этапы. В
[acpp/mat3.rs](../../crates/speech-server/src/engines/acpp/mat3.rs)
`prepare` собирает проверяемый пакет из Mat INT8 и RUAccent 2 small,
для клонирования нужен отдельный CAM++. `Identity::capture` отклоняет
подмену через `SPEECH_STUDIO_AUDIOCPP_SERVER`. `Model::load` передаёт
одну запись Mat в общий механизм запуска audio.cpp (`launch_bound`),
`speak` вызывает `speech_stream`. В [acpp.rs](../../crates/speech-server/src/engines/acpp.rs#L659)
`bind_program` разрешает путь к exe через выбранное поколение
`server_unit(build)`: для Windows это `audiocpp-cpu`, `audiocpp-cuda12`,
`audiocpp-cuda13` или `audiocpp-vulkan`, а не пакет весов `mat-tts-v3`.
Это не доказывает совместное использование
одного процесса другими моделями. Для подтверждения на установке нужны
путь к запущенному exe, PID и список моделей сервера во время синтеза.

## Команды и выдержки из вывода

```text
rg -n -A22 "pub const MAT3" crates/speech-engines/src/catalog.rs
128:pub const MAT3: &str = "mat-tts-v3";
134-        languages: &["ru"],
141-        clone: "timbre",
149-        presets: Vec::new(),
150-        needs_voice: false,

rg -n "mat3_host_real|ignore|MAT_" crates/speech-server/src/engines/acpp/mat3.rs
412:    #[ignore = "needs a CUDA audio.cpp binary, installed original weights and reference WAV"]
413:    fn mat3_host_real_split_install() -> Result<(), Box<dyn std::error::Error>> {
```

Обычный запуск тестов не включает ни этот тест отдельной установки,
ни помеченный `#[ignore]` тест хоста с `MAT_ROOT` и `MAT_WAV`.
Проверки TypeScript и пробелов не запускают синтез.

## Дефекты и исправления

В [описании RUAccent 2](../ruaccent2-engines.md) модуль `mat_v3` ошибочно
был указан вместо ID модели, а сама модель считалась отсутствующей в каталоге.
Исправлены ID, принадлежность к каталогу и формат ударения адаптера
по [prepare.rs](../../crates/speech-engines/src/prepare.rs#L16).
Дефекты синтеза без звукового прогона оценить нельзя.
