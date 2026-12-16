//! Проект Speech: `workspace/<pid>/project.json` вида `speech` — главы из блоков (спикер, голос, текст, указание,
//! пауза после, дубли), состав «спикер → голос» и настройки синтеза. Статус блока выводится, а не хранится: ключ
//! синтеза (текст для синтеза, голос и его файлы, движок, квант, параметры, язык) сравнивается с ключом выбранного
//! дубля — совпал `ready`, нет `stale`, дублей нет `pending`, последняя ошибка на этом ключе `failed`.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::engines::tts_host::Params;

pub(crate) use crate::platform::ids::new_id;
pub(crate) use crate::platform::time::unix_seconds as now;
pub(crate) use crate::platform::workspace::is_pid;

pub const KIND: &str = "speech";
/// Поднимать при смене правил текста или синтеза, меняющей звучание уже озвученного.
const KEY_VERSION: &str = "speech-key-v2";
const LEGACY_KEY_VERSION: &str = "speech-key-v1";

#[cfg(test)]
mod boundary_tests;
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Alignment {
    pub block: String,
    pub take: u32,
    pub fingerprint: String,
    pub rate: f64,
}

/// Длиннее этого блок режется по предложениям: длинный текст Higgs читает хуже и дольше ждать ошибку.
pub const BLOCK_CHARS: usize = 400;

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Take {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alignment: Option<Alignment>,
    pub n: u32,
    pub file: String,
    pub duration: f64,
    pub seed: u64,
    pub temperature: f64,
    pub key: String,
    pub created: u64,
    pub source: String,
    pub synth_secs: f64,
    pub retried: Vec<String>,
    /// The defects of a take the voicing guard kept because every attempt had one (the least damaged): the take is
    /// marked with them in `qc` whatever the project's checks are, for a person to listen to.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub flawed: Vec<String>,
    pub qc: Option<crate::audio::qc::Check>,
    /// Текст блока, по которому озвучен дубль: к нему можно вернуться вместе с дублем.
    pub text: String,
    /// Что в дубле слышно: `text` после подготовки и проекции движка, без разметки — транскрипт рефа продолжения, чтобы
    /// смена движка блока не перечитывала уже озвученное. Пусто у дублей старых проектов: такой дубль продолжением не
    /// служит, ведь собрать его транскрипт по нынешним правилам нельзя.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub spoken: String,
    pub direction: String,
    /// Параметры, с которыми сделан дубль (для истории и повтора).
    pub top_k: u32,
    pub top_p: f64,
    pub max_tokens: u32,
    pub voice: String,
    pub engine: String,
    /// Подгонка под реплику: ускорение, на сколько секунд начат раньше, не влез и с ускорением.
    pub fit_stretch: f64,
    pub fit_lead: f64,
    pub fit_over: bool,
    /// The tempo the engine wrote this take at, a multiple of the normal one (`fit_stretch` measures only the stretching
    /// applied after synthesis): a fragment spliced into the take is voiced at this tempo too, so it does not sound slow
    /// beside the retained audio.
    #[serde(default = "speed_default", skip_serializing_if = "native_speed_is_one")]
    pub native_speed: f64,
    /// Цена облачного дубля из ответа провайдера (USD), если он её назвал.
    pub cost: Option<f64>,
    /// Оценка цены облачного дубля до запуска (USD).
    pub estimate: Option<f64>,
    /// Сколько миллисекунд от начала синтеза до первого звука, у движков, что отдают звук потоком.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_ms: Option<u64>,
    /// A phrase said aloud: milliseconds from its text arriving to its first sound, the wait the person hears.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heard_ms: Option<u64>,
    /// Длина дубля в склейке с ровными паузами, с.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tidy: Option<f64>,
    /// Длина дубля в склейке, когда паузы из текста сохраняются (`tidy_pauses`), с: экспорт с такой настройкой не
    /// срезает аномальные паузы, поэтому и шкала проекта обязана считать её так же. У старых дублей её нет.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tidy_pauses: Option<f64>,
    /// The part of the take the project uses, start and end in seconds, when its edges were moved on the waveform;
    /// the take's file stays as the model made it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cut: Option<[f64; 2]>,
    /// The inserted silence the take's sound really carries, seconds: a repaired take has had some of the written pauses
    /// cut away or replaced, and the check must subtract only what its audio still has. Absent - count from its text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inserted_silence: Option<f64>,
    /// The part of that silence inside the take's speech (between its phrases), seconds: the length checks subtract it from
    /// the measured sound, so a surviving edge pause must not stand in for it. Absent - count from its text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inserted_silence_inner: Option<f64>,
    /// Размер файла дубля при записи; 0 — не записан (дубли старых проектов), файл тогда не сверяется.
    #[serde(skip_serializing_if = "is_zero")]
    pub bytes: u64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

fn speed_default() -> f64 {
    1.0
}

fn native_speed_is_one(n: &f64) -> bool {
    (*n - 1.0).abs() < 1e-9
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct BlockError {
    pub key: String,
    pub text: String,
}

/// A clip's montage in the track editor (VideoSOS clip controls): gain in dB and fades in seconds.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Mix {
    pub gain_db: f64,
    pub fade_in: f64,
    pub fade_out: f64,
}

impl Mix {
    pub const GAIN_DB: std::ops::RangeInclusive<f64> = -40.0..=24.0;

    pub fn is_flat(&self) -> bool {
        *self == Mix::default()
    }

    /// The samples with the gain, then the fades: linear in amplitude over their length, each no longer than the clip.
    pub fn apply(&self, samples: &mut [f32], sr: u32) {
        if self.is_flat() {
            return;
        }
        let gain = 10f32.powf(self.gain_db as f32 / 20.0);
        let n = samples.len();
        let fade_in = ((self.fade_in * sr as f64) as usize).min(n);
        let fade_out = ((self.fade_out * sr as f64) as usize).min(n);
        for (k, s) in samples.iter_mut().enumerate() {
            let mut g = gain;
            if k < fade_in {
                g *= k as f32 / fade_in as f32;
            }
            if n - k <= fade_out {
                g *= (n - k - 1) as f32 / fade_out as f32;
            }
            *s *= g;
        }
    }
}

/// Свой реф реплики вместо голоса: звук в `refs/` проекта и что в нём сказано. `whole` — клип целиком в контекст
/// движка (продолжение речи), иначе он режется до предела рефа, как голос библиотеки.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct OwnRef {
    pub file: String,
    pub text: String,
    pub whole: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct WordNote {
    pub quote: String,
    pub note: String,
    pub marker: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Block {
    pub id: String,
    pub speaker: String,
    pub voice: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub own_ref: Option<OwnRef>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub match_previous: bool,
    pub text: String,
    pub direction: String,
    pub pause_ms: Option<i64>,
    /// Свой движок блока; нет — движок персонажа или проекта.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    /// Перебивание (отрицательная пауза) обрывает предыдущую реплику, а не звучит поверх неё.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub cut_previous: bool,
    pub hidden: bool,
    pub takes: Vec<Take>,
    pub active: Option<u32>,
    pub pinned: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approved_take: Option<u32>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub approved_take_inferred: bool,
    pub error: Option<BlockError>,
    /// Заметка к блоку: на синтез не влияет.
    pub note: String,
    /// Цвет маркера (`red`, `amber`, `green`, `blue`, `violet`) или пусто.
    pub marker: String,
    /// Blind comparisons of engines on this block: the two sides heard and which one was picked.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ab: Vec<AbVote>,
    /// Ревью блока: `approved` — утверждён (текст закрыт, «озвучить всё» его не трогает), `fix` — на исправление.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub review: String,
    /// Заметки к словам блока: цитата, заметка и цвет маркера (вслух не читаются).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub word_notes: Vec<WordNote>,
    /// Язык блока, когда он не язык проекта (вставка на другом языке); пусто — язык проекта.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub lang: String,
    /// Свои параметры синтеза блока; нет — персонажа или проекта.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<crate::engines::tts_host::Params>,
    /// The voice effect of the block (`voice_fx::KINDS`): `none` takes its speaker's off, empty — its speaker's.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub fx: String,
    /// The montage of the block's clip: its gain and fades, applied where it sounds, the take staying as it is.
    #[serde(skip_serializing_if = "Mix::is_flat")]
    pub mix: Mix,
    /// Время реплики субтитров, с: в проекте по таймкодам блок звучит в нём.
    pub start: Option<f64>,
    pub end: Option<f64>,
}

/// A side of a blind comparison: an engine and a voice (none — the block's own).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct AbSide {
    pub engine: String,
    pub voice: Option<String>,
    /// The take it made on the block.
    pub take: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct AbVote {
    pub sides: Vec<AbSide>,
    /// The side picked, by its place in `sides`; none — no difference heard.
    pub picked: Option<usize>,
}

pub const MARKERS: [&str; 5] = ["red", "amber", "green", "blue", "violet"];

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Chapter {
    pub id: String,
    pub title: String,
    pub blocks: Vec<Block>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct QcSettings {
    /// Распознать каждый новый дубль и сравнить с текстом.
    pub asr_check: bool,
    pub strictness: String,
    /// Сколько дублей на блок; больше одного — лучший выбирается проверкой.
    pub takes: u32,
    /// Сверять голос дубля с рефом (WeSpeaker): непохожий — повтор и пометка.
    pub similarity: bool,
    /// The kinds of `audio_flags` the sound of each new take is checked for; the cheap ones unless turned off.
    pub heuristics: Vec<String>,
}

impl Default for QcSettings {
    fn default() -> Self {
        QcSettings { asr_check: false, strictness: "normal".into(), takes: 1, similarity: false, heuristics: crate::audio::flags::CHEAP.iter().map(|k| k.to_string()).collect() }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub lang: String,
    pub engine: String,
    pub params: Params,
    pub voice: Option<String>,
    pub pause_same_ms: i64,
    pub pause_switch_ms: i64,
    pub loudness: String,
    pub qc: QcSettings,
    /// Русский текст перед озвучкой проходит разметку ударений и «ё» (stress.rs); движок берёт из неё то, что читает.
    pub auto_stress: bool,
    /// Русский текст перед озвучкой проходит нормализацию: числа, даты, единицы словами (normalize_ru.rs).
    pub normalize: bool,
    /// Группы правил нормализации, которые не читать словами (`normalize_ru::GROUPS`): телефоны, коды…
    pub normalize_off: Vec<String>,
    /// Блоки звучат во времени своих реплик (проект из субтитров), а не друг за другом.
    pub timeline: bool,
    /// Предел ускорения клипа под реплику (как в Dub).
    pub max_stretch: f64,
    /// Не влезающая реплика сначала начинается раньше, в тишину перед ней (до 1 с), и только потом ускоряется.
    pub lead_into_silence: bool,
    /// Паузы склейки — тихий room tone, а не цифровой ноль (у пресета ACX — всегда, с тишиной по краям).
    pub room_tone: bool,
    /// В паузу 0,4–1,8 с между блоками перед следующим ставится тихий вдох (Dub `breath_on`).
    pub breaths: bool,
    /// Сквозная интонация: блок берёт рефом предыдущий дубль того же голоса с его текстом (продолжение речи Higgs).
    pub continuation: bool,
    /// Склейка берёт дубли без тишины по краям и без аномальных пауз внутри (дубль на диске остаётся как есть).
    pub tidy_pauses: bool,
    /// Склейка выравнивает каждый кусок к общей громкости до громкости программы (Dub `normalize_voice`).
    pub level_pieces: bool,
    /// Окно само включает прослушивание, когда озвучка заканчивается: озвученный блок или проект с первого блока.
    pub autoplay: bool,
    /// The export's file name by a template (`speech_jobs::EXPORT_NAME_KEYS`); empty — the studio's own names.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub export_name: String,
    /// The per-block export's file names by a template (`speech_jobs::CLIP_NAME_KEYS`); empty — the studio's own.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub clip_name: String,
    /// Движок `openrouter`: модель и голос (пусто — из «Облака»).
    pub cloud_model: String,
    pub cloud_voice: String,
    /// Значения формы облачной модели fal или Runware (голос, скорость…), кроме текста.
    pub cloud_values: serde_json::Map<String, Value>,
    /// The voice of each language a block is written in when it is not the project's: Russian text with English
    /// passages read by an English voice. A block's own voice comes first.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub lang_voices: BTreeMap<String, String>,
    /// One voice for the whole project: every block speaks with the project's engine, voice and sampling, while the
    /// cast, the blocks' own voices and the voices by language are kept for going back to all voices.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub one_voice: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { lang: "auto".into(), engine: "higgs".into(), params: Params::default(), voice: None, pause_same_ms: 300, pause_switch_ms: 600, loudness: "video".into(), qc: QcSettings::default(), auto_stress: true, normalize: true, normalize_off: Vec::new(), timeline: false, max_stretch: 1.25, lead_into_silence: true, room_tone: false, breaths: false, continuation: false, tidy_pauses: true, level_pieces: true, autoplay: false, export_name: String::new(), clip_name: String::new(), cloud_model: String::new(), cloud_voice: String::new(), cloud_values: serde_json::Map::new(), lang_voices: BTreeMap::new(), one_voice: false }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct SpeechProject {
    pub kind: String,
    pub version: u32,
    pub name: String,
    pub created: u64,
    pub settings: Settings,
    pub cast: BTreeMap<String, String>,
    /// Движок персонажа, когда он не тот, что у проекта (только локальные движки: у облака одна настройка на проект).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub cast_engines: BTreeMap<String, String>,
    /// Параметры синтеза персонажа, когда они не те, что у проекта; блок может задать свои поверх.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub cast_params: BTreeMap<String, crate::engines::tts_host::Params>,
    /// What is known of each character for picking its voice: gender and age, from the director's registry or the user.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub characters: BTreeMap<String, Character>,
    /// The voice effect of each character that has one (`voice_fx::KINDS`): every line of theirs sounds through it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cast_fx: BTreeMap<String, String>,
    pub chapters: Vec<Chapter>,
    /// Словарь произношения проекта: срабатывает раньше глобального.
    pub dictionary: Vec<crate::text::pron_dict::Entry>,
    /// Проект из книги: название, автор и файл обложки в папке проекта — в метаданные и обложку аудиокниги.
    pub book: Option<BookMeta>,
    /// Ключ инструмента агента «одним вызовом»: повторный вызов с теми же входами находит этот проект.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub key: String,
    /// The book's or the play's own tracks beside the voices — music, sounds, ambience — mixed into the export.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tracks: Vec<Track>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) director_baselines: BTreeMap<String, super::director_baseline::ChapterBaseline>,
    #[serde(skip_serializing_if = "super::director_annotations::DirectorAnnotations::is_empty")]
    pub(crate) director_annotations: super::director_annotations::DirectorAnnotations,
}

/// A track of the book or play: its clips on the export's time scale, its gain over theirs, muted or not.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Track {
    pub id: String,
    pub name: String,
    pub gain_db: f64,
    pub muted: bool,
    pub clips: Vec<TrackClip>,
}

/// A sound on a track: a copy in the project's `media/`, where it starts in the export, the part of it kept and its
/// montage; a song made in a music studio keeps where it came from (`source`: the studio, the song, the form's values).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct TrackClip {
    pub id: String,
    pub file: String,
    pub label: String,
    pub start: f64,
    pub duration: f64,
    pub cut: Option<[f64; 2]>,
    #[serde(skip_serializing_if = "Mix::is_flat")]
    pub mix: Mix,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<Value>,
}

impl TrackClip {
    /// The part of the file the clip plays, in seconds.
    pub fn kept(&self) -> [f64; 2] {
        self.cut.unwrap_or([0.0, self.duration])
    }
}

/// A character's gender (`female`, `male`) and age (`child`, `teen`, `adult`, `senior`), each empty when unknown.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Character {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub gender: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub age: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct BookMeta {
    pub title: String,
    pub author: String,
    pub cover: Option<String>,
}

impl Default for SpeechProject {
    fn default() -> Self {
        SpeechProject { kind: KIND.into(), version: 1, name: String::new(), created: 0, settings: Settings::default(), cast: BTreeMap::new(), cast_engines: BTreeMap::new(), cast_params: BTreeMap::new(), characters: BTreeMap::new(), cast_fx: BTreeMap::new(), chapters: Vec::new(), dictionary: Vec::new(), book: None, key: String::new(), tracks: Vec::new(), director_baselines: BTreeMap::new(), director_annotations: Default::default() }
    }
}

/// Проект по таймкодам из реплик субтитров: реплика — блок; говорящий — из файла или рассказчик.
pub fn from_cues(name: &str, cues: &[crate::text::subimport::Cue], narrator: &str) -> SpeechProject {
    let blocks = cues
        .iter()
        .map(|c| Block {
            id: new_id(),
            speaker: c.speaker.clone().unwrap_or_else(|| narrator.to_string()),
            text: c.text.clone(),
            start: Some(c.start),
            end: Some(c.end),
            ..Default::default()
        })
        .collect();
    let mut project = SpeechProject { name: name.to_string(), created: now(), ..Default::default() };
    project.settings.timeline = true;
    project.chapters.push(Chapter { id: new_id(), title: String::new(), blocks });
    project
}

pub struct EngineRule<'a> {
    pub id: &'a str,
    pub cloud: bool,
}

pub struct ValidationRules<'a> {
    pub engines: &'a [EngineRule<'a>],
    pub genders: &'a [&'a str],
    pub ages: &'a [&'a str],
}

impl SpeechProject {
    pub fn blocks(&self) -> impl DoubleEndedIterator<Item = &Block> {
        self.chapters.iter().flat_map(|c| c.blocks.iter())
    }

    pub fn block_mut(&mut self, id: &str) -> Option<&mut Block> {
        self.chapters.iter_mut().flat_map(|c| c.blocks.iter_mut()).find(|b| b.id == id)
    }

    /// Names the library voice `from` as `to` wherever the project speaks with it or made a take with it; whether it
    /// did anywhere.
    pub fn rename_voice(&mut self, from: &str, to: &str) -> bool {
        let mut changed = false;
        let mut swap = |v: &mut String| {
            if v == from {
                *v = to.to_string();
                changed = true;
            }
        };
        if let Some(v) = self.settings.voice.as_mut() {
            swap(v);
        }
        self.settings.lang_voices.values_mut().for_each(&mut swap);
        self.cast.values_mut().for_each(&mut swap);
        self.dictionary.iter_mut().for_each(|entry| swap(&mut entry.voice));
        for b in self.chapters.iter_mut().flat_map(|c| c.blocks.iter_mut()) {
            if let Some(v) = b.voice.as_mut() {
                swap(v);
            }
            b.takes.iter_mut().for_each(|t| swap(&mut t.voice));
        }
        changed
    }

    /// Движок, что озвучивает блок: свой блока, персонажа, проекта; в режиме одного голоса — проекта.
    pub fn engine_of<'a>(&'a self, b: &'a Block) -> &'a str {
        if self.settings.one_voice {
            return &self.settings.engine;
        }
        b.engine.as_deref().filter(|e| !e.is_empty()).or_else(|| self.cast_engines.get(&b.speaker).map(String::as_str).filter(|e| !e.is_empty())).unwrap_or(&self.settings.engine)
    }

    /// Голос блока: свой, иначе по языку блока, иначе спикера по составу, иначе голос проекта; `None` — базовый голос
    /// движка. В режиме одного голоса — голос проекта.
    pub fn voice_of(&self, b: &Block) -> Option<String> {
        if self.settings.one_voice {
            return self.settings.voice.clone().filter(|v| !v.is_empty());
        }
        let own_lang = (!b.lang.is_empty() && b.lang != self.settings.lang).then(|| self.settings.lang_voices.get(&b.lang)).flatten();
        b.voice
            .clone()
            .filter(|v| !v.is_empty())
            .or_else(|| own_lang.cloned().filter(|v| !v.is_empty()))
            .or_else(|| self.cast.get(&b.speaker).cloned().filter(|v| !v.is_empty()))
            .or_else(|| self.settings.voice.clone().filter(|v| !v.is_empty()))
    }

    /// The sampling the block is voiced with: its own, else its speaker's, else the project's; with one voice the
    /// project's.
    pub fn params_of<'a>(&'a self, b: &'a Block) -> &'a crate::engines::tts_host::Params {
        if self.settings.one_voice {
            return &self.settings.params;
        }
        b.params.as_ref().or_else(|| self.cast_params.get(&b.speaker)).unwrap_or(&self.settings.params)
    }

    /// The voice effect the block sounds through: its own, else its speaker's; `None` — none.
    pub fn fx_of<'a>(&'a self, b: &'a Block) -> Option<&'a str> {
        let own = Some(b.fx.as_str()).filter(|f| !f.is_empty());
        own.or_else(|| self.cast_fx.get(&b.speaker).map(String::as_str)).filter(|f| *f != "none")
    }

    /// The block's language: its own when it has one, else the project's (`auto` included).
    pub fn lang_of<'a>(&'a self, b: &'a Block) -> &'a str {
        if b.lang.is_empty() { &self.settings.lang } else { &b.lang }
    }

    /// Ид блоков и глав уникальны, у каждого блока есть ид, пустые главы допустимы, ссылки на дубли верны.
    pub fn validate(&self, rules: &ValidationRules) -> Result<(), String> {
        if self.kind != KIND {
            return Err(format!("this is a {} project, not a speech one", self.kind));
        }
        self.settings.params.checked()?;
        let mut seen_tracks = std::collections::HashSet::new();
        for track in &self.tracks {
            if track.id.is_empty() || !seen_tracks.insert(track.id.as_str()) {
                return Err(format!("track id {:?} is empty or repeated", track.id));
            }
            if !Mix::GAIN_DB.contains(&track.gain_db) {
                return Err(format!("track {}: gain {} dB must be {}..{}", track.name, track.gain_db, Mix::GAIN_DB.start(), Mix::GAIN_DB.end()));
            }
            for clip in &track.clips {
                let [a, z] = clip.kept();
                let mix_ok = Mix::GAIN_DB.contains(&clip.mix.gain_db) && clip.mix.fade_in >= 0.0 && clip.mix.fade_out >= 0.0;
                if clip.id.is_empty() || !seen_tracks.insert(clip.id.as_str()) || !super::naming::safe_file(&clip.file) || !(clip.start >= 0.0) || !(a >= 0.0 && z > a && z <= clip.duration + 1e-3) || !mix_ok {
                    return Err(format!("track {}: clip {:?} ({}) needs its own id, a file of media/, a start not below 0, a cut inside its {} s and a gain {}..{} dB", track.name, clip.id, clip.file, clip.duration, Mix::GAIN_DB.start(), Mix::GAIN_DB.end()));
                }
            }
        }
        if let Some(b) = self.blocks().find(|b| !Mix::GAIN_DB.contains(&b.mix.gain_db) || !(b.mix.fade_in >= 0.0 && b.mix.fade_out >= 0.0 && b.mix.fade_in.is_finite() && b.mix.fade_out.is_finite())) {
            return Err(format!("block {}: gain {} dB must be {}..{} and fades {} s, {} s not below 0", b.id, b.mix.gain_db, Mix::GAIN_DB.start(), Mix::GAIN_DB.end(), b.mix.fade_in, b.mix.fade_out));
        }
        super::naming::name_keys(&self.settings.export_name, &super::naming::EXPORT_NAME_KEYS)?;
        super::naming::name_keys(&self.settings.clip_name, &super::naming::CLIP_NAME_KEYS)?;
        for (speaker, params) in &self.cast_params {
            params.checked().map_err(|e| format!("speaker {speaker}: {e}"))?;
        }
        if let Some((who, fx)) = self.cast_fx.iter().find(|(_, f)| !crate::voices::fx::KINDS.contains(&f.as_str())) {
            return Err(format!("speaker {who}: voice effect {fx} is not one of {:?}", crate::voices::fx::KINDS));
        }
        if let Some(b) = self.blocks().find(|b| !b.fx.is_empty() && b.fx != "none" && !crate::voices::fx::KINDS.contains(&b.fx.as_str())) {
            return Err(format!("block {}: voice effect {} is not one of {:?} or none", b.id, b.fx, crate::voices::fx::KINDS));
        }
        for (name, c) in &self.characters {
            if !rules.genders.contains(&c.gender.as_str()) || !rules.ages.contains(&c.age.as_str()) {
                return Err(format!("character {name}: gender is one of {:?} and age one of {:?}", rules.genders, rules.ages));
            }
        }
        if let Some(g) = self.settings.normalize_off.iter().find(|g| !crate::text::normalize_ru::GROUPS.contains(&g.as_str())) {
            return Err(format!("normalize_off: {g} is not one of {}", crate::text::normalize_ru::GROUPS.join(", ")));
        }
        if !(1.0..=2.0).contains(&self.settings.max_stretch) {
            return Err(format!("max_stretch {} is outside 1.0..2.0", self.settings.max_stretch));
        }
        crate::text::pron_dict::validate(&self.dictionary)?;
        let mut seen = std::collections::HashSet::new();
        for c in &self.chapters {
            if c.id.is_empty() || !seen.insert(format!("c:{}", c.id)) {
                return Err(format!("chapter id {:?} is empty or repeated", c.id));
            }
            for b in &c.blocks {
                if b.id.is_empty() || !seen.insert(format!("b:{}", b.id)) {
                    return Err(format!("block id {:?} is empty or repeated", b.id));
                }
                for n in [b.active, b.pinned].into_iter().flatten() {
                    if !b.takes.iter().any(|t| t.n == n) {
                        return Err(format!("block {} points at take {n}, which it does not have", b.id));
                    }
                }
                if let Some(n) = b.approved_take {
                    if b.takes.iter().filter(|take| take.n == n).count() != 1 {
                        return Err(format!("block {} must have one saved take numbered {n} for approval", b.id));
                    }
                }
                if let Some(t) = b.takes.iter().find(|t| t.cut.is_some_and(|[a, z]| !(a >= 0.0 && z > a + 0.05 && z <= t.duration + 0.05))) {
                    return Err(format!("block {} take {}: cut is a start and an end inside 0..{} seconds", b.id, t.n, t.duration));
                }
                if let (Some(a), Some(z)) = (b.start, b.end) {
                    if !(a >= 0.0 && z > a) {
                        return Err(format!("block {} cue {a}..{z} is not a forward span", b.id));
                    }
                }
                if !b.marker.is_empty() && !MARKERS.contains(&b.marker.as_str()) {
                    return Err(format!("block {} marker {:?} is not one of {MARKERS:?}", b.id, b.marker));
                }
                if !(b.lang.is_empty() || (2..=3).contains(&b.lang.len()) && b.lang.chars().all(|c| c.is_ascii_lowercase())) {
                    return Err(format!("block {} lang {:?} is not a language code such as en", b.id, b.lang));
                }
                if let Some(params) = &b.params {
                    params.checked().map_err(|e| format!("block {}: {e}", b.id))?;
                }
                if !matches!(b.review.as_str(), "" | "approved" | "fix") {
                    return Err(format!("block {} review {:?} is not approved, fix or none", b.id, b.review));
                }
                if let Some(w) = b.word_notes.iter().find(|w| w.quote.trim().is_empty() || (!w.marker.is_empty() && !MARKERS.contains(&w.marker.as_str()))) {
                    return Err(format!("block {} word note {:?}: a quote and a marker of {MARKERS:?} or none", b.id, w.quote));
                }
                if let Some(e) = b.engine.as_deref().filter(|e| !e.is_empty()) {
                    own_engine_ok(e, &self.settings.engine, rules).map_err(|why| format!("block {}: {why}", b.id))?;
                }
                if let Some(p) = b.pause_ms {
                    if !(-2000..=10_000).contains(&p) {
                        return Err(format!("block {} pause {p} ms is outside -2000..10000", b.id));
                    }
                }
            }
        }
        for (speaker, e) in self.cast_engines.iter().filter(|(_, e)| !e.is_empty()) {
            own_engine_ok(e, &self.settings.engine, rules).map_err(|why| format!("speaker {speaker}: {why}"))?;
        }
        for p in [self.settings.pause_same_ms, self.settings.pause_switch_ms] {
            if !(-2000..=10_000).contains(&p) {
                return Err(format!("pause {p} ms is outside -2000..10000"));
            }
        }
        if !matches!(self.settings.qc.strictness.as_str(), "strict" | "normal" | "lenient") {
            return Err(format!("strictness {} is not one of strict, normal, lenient", self.settings.qc.strictness));
        }
        if !(1..=20).contains(&self.settings.qc.takes) {
            return Err(format!("takes per block {} is outside 1..20", self.settings.qc.takes));
        }
        if !matches!(self.settings.loudness.as_str(), "off" | "video" | "podcast" | "acx") {
            return Err(format!("loudness preset {} is not one of off, video, podcast, acx", self.settings.loudness));
        }
        Ok(())
    }
}

/// Начало видимого текста блока для строки прогресса.
pub fn visible_snippet(text: &str) -> String {
    let v = crate::speech::text::visible(text);
    let mut out: String = v.chars().take(40).collect();
    if v.chars().count() > 40 {
        out.push('…');
    }
    out
}

static DIALOG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(?:\[([^\[\]\n]{1,40})\]\s+|([\p{L}][\p{L}\p{N} ._'-]{0,30}?)\s*(?::\s+|：\s*))(\S.*)$").expect("dialog"));
static SENTENCE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^.!?…]+[.!?…]+[»”\x22)]*\s*|[^.!?…]+$").expect("sentence"));

/// Длинный абзац — по предложениям в куски не длиннее `BLOCK_CHARS`.
fn chunk(text: &str) -> Vec<String> {
    let text = text.trim();
    if text.chars().count() <= BLOCK_CHARS {
        return vec![text.to_string()];
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    for s in SENTENCE.find_iter(text).map(|m| m.as_str().trim()).filter(|s| !s.is_empty()) {
        if !cur.is_empty() && cur.chars().count() + 1 + s.chars().count() > BLOCK_CHARS {
            out.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(s);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Текст → блоки (спикер, текст). Диалог — когда не меньше половины строк начинаются с `Имя:` или `[Имя]` и
/// спикеров не больше восьми; иначе абзацы рассказчика, длинные — по предложениям. В диалоге строка без имени сразу
/// под репликой — её продолжение, а после пустой строки — абзац рассказчика.
#[cfg(test)]
pub fn split_text(text: &str, narrator: &str) -> Vec<(String, String)> {
    split_text_lines(text, narrator, None)
}

/// Text with one kind of line ending: a book pasted on Windows (CRLF) must split like one written with LF.
fn lf(text: &str) -> std::borrow::Cow<'_, str> {
    if text.contains('\r') {
        std::borrow::Cow::Owned(text.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        std::borrow::Cow::Borrowed(text)
    }
}

/// A line of nothing but whitespace — spaces, tabs, a non-breaking space from a copied page — is a blank line: the
/// paragraphs it separates stay apart, as they do on a bare empty line.
fn blank_lines_empty(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.lines().any(|line| !line.is_empty() && line.trim().is_empty()) {
        return std::borrow::Cow::Borrowed(text);
    }
    std::borrow::Cow::Owned(text.lines().map(|line| if line.trim().is_empty() { "" } else { line }).collect::<Vec<_>>().join("\n"))
}

fn normalize_pasted_text(text: &str) -> Cow<'_, str> {
    const ESCAPED_SPACE: &str = "&#x20;";
    // An escaped blank line distinguishes copied Markdown from literal backslashes in a plain-text script.
    if !text.lines().any(|line| line.trim().strip_suffix('\\').is_some_and(|s| s.trim_end() == ESCAPED_SPACE)) {
        return Cow::Borrowed(text);
    }
    let lines = text.lines().map(|line| {
        let line = line.trim_start().trim_start_matches(ESCAPED_SPACE).trim();
        if line == "\\" {
            return "";
        }
        line.strip_suffix(" \\").unwrap_or(line).trim_end()
    });
    Cow::Owned(lines.collect::<Vec<_>>().join("\n"))
}

/// `split_text`, and with `lines` the direct speech of each narrator paragraph (`direct_speech`) goes to that speaker,
/// the author's words staying the narrator's.
pub fn split_text_lines(text: &str, narrator: &str, lines: Option<&str>) -> Vec<(String, String)> {
    let text = lf(text);
    if let Some(tags) = dialog_tags(&text) {
        let mut out: Vec<(String, String)> = Vec::new();
        let mut after_break = true;
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() {
                after_break = true;
                continue;
            }
            match tags.get(line).cloned().flatten() {
                Some((s, t)) => out.extend(chunk(&t).into_iter().map(|c| (s.clone(), c))),
                None => match out.last_mut() {
                    Some(last) if !after_break => {
                        last.1.push(' ');
                        last.1.push_str(line);
                    }
                    _ => out.extend(chunk(line).into_iter().map(|c| (narrator.to_string(), c))),
                },
            }
            after_break = false;
        }
        return out;
    }
    let text = blank_lines_empty(&text);
    text.split("\n\n")
        .flat_map(|p| {
            let p = p.split_whitespace().collect::<Vec<_>>().join(" ");
            let parts = match lines {
                Some(who) => crate::text::direct_speech::split(&p).into_iter().map(|(speech, t)| (if speech { who } else { narrator }, t)).collect(),
                None => vec![(narrator, p)],
            };
            parts
                .into_iter()
                .flat_map(|(who, t)| chunk(&t).into_iter().filter(|c| !c.is_empty()).map(|c| (who.to_string(), c)).collect::<Vec<_>>())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Строки текста с их спикером, если текст — диалог (хотя бы две строки с `Имя:` или `[Имя]` и не меньше половины
/// непустых строк, не больше восьми спикеров): строка → `Some((спикер, реплика))` или `None` для строки без имени.
/// Одна строка «Слово: текст» — фраза, а не диалог («Внимание: поезд прибывает»).
fn dialog_tags(text: &str) -> Option<std::collections::HashMap<&str, Option<(String, String)>>> {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let tags: std::collections::HashMap<&str, Option<(String, String)>> = lines
        .iter()
        .map(|l| (*l, DIALOG.captures(l).map(|c| (c.get(1).or_else(|| c.get(2)).map(|m| m.as_str().trim().to_string()).unwrap_or_default(), c[3].trim().to_string()))))
        .collect();
    let tagged = lines.iter().filter(|l| tags.get(*l).is_some_and(Option::is_some)).count();
    let speakers: std::collections::BTreeSet<&str> = tags.values().flatten().map(|(s, _)| s.as_str()).collect();
    (tagged >= 2 && tagged * 2 >= lines.len() && speakers.len() <= 8).then_some(tags)
}

/// Новый проект из текста: одна глава, блоки по `blocks_of`.
pub fn from_text(name: &str, text: &str, narrator: &str) -> SpeechProject {
    SpeechProject {
        name: name.to_string(),
        created: now(),
        chapters: vec![Chapter { id: new_id(), title: String::new(), blocks: blocks_of(&normalize_pasted_text(text), narrator, None) }],
        ..Default::default()
    }
}

/// The chapters a text is split into for a project whose text is replaced whole: one chapter, named by the caller, cut
/// by the asked split (`paragraphs`, `blank` or `lines`); an empty text leaves no chapter at all.
pub fn chapters_from_text(text: &str, split: &str, narrator: &str, title: &str) -> Vec<Chapter> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    let project = match split {
        "lines" => from_lines("", text, narrator),
        "blank" => from_blank_lines("", text, narrator),
        _ => from_text("", text, narrator),
    };
    project.chapters.into_iter().map(|mut chapter| { chapter.title = title.to_string(); chapter }).collect()
}

/// Пакет: каждый абзац между пустыми строками — один блок целиком, без нарезки длинного абзаца по предложениям.
pub fn from_blank_lines(name: &str, text: &str, narrator: &str) -> SpeechProject {
    let normalized = normalize_pasted_text(text);
    let text = lf(&normalized);
    let text = blank_lines_empty(&text);
    let tags = dialog_tags(&text);
    let speaker_of = |line: &str| tags.as_ref().and_then(|t| t.get(line).cloned().flatten());
    let mut blocks: Vec<Block> = Vec::new();
    for paragraph in text.split("\n\n") {
        let lines: Vec<&str> = paragraph.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
        let p = lines.join(" ");
        if lines.iter().any(|line| speaker_of(line).is_some()) {
            let mut last: Option<usize> = None;
            for line in lines {
                match speaker_of(line) {
                    Some((speaker, said)) => {
                        blocks.push(Block { id: new_id(), speaker, text: said, ..Default::default() });
                        last = Some(blocks.len() - 1);
                    }
                    None => match last {
                        Some(i) => {
                            blocks[i].text.push(' ');
                            blocks[i].text.push_str(line);
                        }
                        None => {
                            blocks.push(Block { id: new_id(), speaker: narrator.to_string(), text: line.to_string(), ..Default::default() });
                            last = Some(blocks.len() - 1);
                        }
                    },
                }
            }
            continue;
        }
        let p = p.split_whitespace().collect::<Vec<_>>().join(" ");
        // a surplus blank line is no paragraph at all: only a paragraph that says nothing (a scene break marker) spaces blocks
        if p.is_empty() {
            continue;
        }
        if says_nothing(&p) {
            // a paragraph that says nothing is a scene break: it spaces the blocks around it, it is not a block of its own
            if let Some(prev) = blocks.last_mut() {
                prev.pause_ms = Some(prev.pause_ms.unwrap_or(0).max(SCENE_BREAK_MS));
            }
            continue;
        }
        blocks.push(Block { id: new_id(), speaker: narrator.to_string(), text: p, ..Default::default() });
    }
    SpeechProject { name: name.to_string(), created: now(), chapters: vec![Chapter { id: new_id(), title: String::new(), blocks }], ..Default::default() }
}

/// Пакет: каждая непустая строка — отдельный клип (блок), без нарезки; в диалоге строка `Имя: …` — реплика этого
/// спикера, как в разборе по абзацам.
pub fn from_lines(name: &str, text: &str, narrator: &str) -> SpeechProject {
    let text = normalize_pasted_text(text);
    let tags = dialog_tags(&text);
    let blocks = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| {
            let (speaker, said) = tags.as_ref().and_then(|t| t.get(l).cloned().flatten()).unwrap_or_else(|| (narrator.to_string(), l.to_string()));
            Block { id: new_id(), speaker, text: said, ..Default::default() }
        })
        .collect();
    SpeechProject { name: name.to_string(), created: now(), chapters: vec![Chapter { id: new_id(), title: String::new(), blocks }], ..Default::default() }
}

/// The blocks of a text cut by the asked split mode: `paragraphs` (long ones at sentences) or `lines` (one per
/// non-empty line).
fn blocks_by_split(text: &str, split: &str, narrator: &str) -> Vec<Block> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let project = match split {
        "lines" => from_lines("", &text, narrator),
        "blank" => from_blank_lines("", &text, narrator),
        _ => from_text("", &text, narrator),
    };
    project.chapters.into_iter().flat_map(|c| c.blocks).collect()
}

/// A project from a text whose chapters are marked: a line starting with `#` opens a chapter named by the rest of the
/// line, a line of `---` opens an unnamed one; the text between markers is cut into blocks as a plain text is. A text
/// with no marker is one chapter, as `from_text` makes it; markers with no text under them open no chapter.
pub fn from_marked_text(name: &str, text: &str, narrator: &str) -> SpeechProject {
    let text = lf(text);
    let mut chapters: Vec<Chapter> = Vec::new();
    let mut title = String::new();
    let mut body = String::new();
    let mut close = |title: &mut String, body: &mut String| {
        if body.trim().is_empty() {
            return;
        }
        let blocks = blocks_by_split(body, "paragraphs", narrator);
        chapters.push(Chapter { id: new_id(), title: std::mem::take(title), blocks });
        body.clear();
    };
    for line in text.lines() {
        let trimmed = line.trim();
        let heading = trimmed.starts_with('#').then(|| trimmed.trim_start_matches('#').trim().to_string());
        if heading.is_some() || trimmed == "---" {
            close(&mut title, &mut body);
            title = heading.unwrap_or_default();
        } else {
            body.push_str(line);
            body.push('\n');
        }
    }
    close(&mut title, &mut body);
    SpeechProject { name: name.to_string(), created: now(), chapters, ..Default::default() }
}

/// A project that opens with at least one chapter and one block to type into, whatever source it was made from: a text
/// of markers alone opens empty instead of reading its own markers aloud.
pub fn ensure_first_block(project: &mut SpeechProject, narrator: &str) {
    if project.chapters.is_empty() {
        project.chapters.push(Chapter { id: new_id(), title: String::new(), blocks: Vec::new() });
    }
    if project.chapters[0].blocks.is_empty() {
        project.chapters[0].blocks.push(Block { id: new_id(), speaker: narrator.to_string(), ..Default::default() });
    }
}

/// A project from files: each file is a chapter of its own (named by the file, its extension dropped), its text cut by
/// `split` into blocks. An export by chapters then gives a file per source file.
pub fn from_files_split(name: &str, files: &[(String, String)], narrator: &str, split: &str) -> SpeechProject {
    let chapters = files
        .iter()
        .filter(|(_, text)| !text.trim().is_empty())
        .map(|(file, text)| {
            let title = std::path::Path::new(file).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| file.clone());
            Chapter { id: new_id(), title, blocks: blocks_by_split(text, split, narrator) }
        })
        .collect();
    SpeechProject { name: name.to_string(), created: now(), chapters, ..Default::default() }
}

/// Script hints for the director only. Mixed or unsupported scripts must not establish a shared language.
pub(super) fn review_language<'a>(project: &'a SpeechProject, block: &'a Block) -> &'a str {
    let lang = project.lang_of(block);
    if !matches!(lang, "" | "auto") {
        return lang;
    }
    // Check Han before the mixed Han/kana and Han/Hangul rules. Do not assign a
    // language from a single matching character in a line with unrelated scripts.
    static RULES: LazyLock<Vec<(&str, Regex)>> = LazyLock::new(|| {
        [
            ("zh", r"\p{Han}"),
            ("ja", r"[\p{Hiragana}\p{Katakana}\p{Han}ー]"),
            ("ko", r"[\p{Hangul}\p{Han}]"),
            ("ru", r"[А-Яа-яЁё]"),
            ("en", r"\p{Latin}"),
            ("el", r"\p{Greek}"),
            ("he", r"\p{Hebrew}"),
            ("ar", r"\p{Arabic}"),
            ("hi", r"\p{Devanagari}"),
            ("th", r"\p{Thai}"),
        ]
        .into_iter()
        .map(|(lang, script)| (lang, Regex::new(&format!(r"\A{script}+\z")).expect("director language script")))
        .collect()
    });
    let text = crate::speech::text::visible(&block.text);
    let letters: String = text.chars().filter(|c| c.is_alphabetic()).collect();
    RULES.iter().find(|(_, rule)| rule.is_match(&letters)).map_or("auto", |(lang, _)| *lang)
}

pub(super) fn same_review_language(project: &SpeechProject, left: &Block, right: &Block) -> bool {
    let lang = review_language(project, left);
    lang != "auto" && lang == review_language(project, right)
}

pub(super) fn previous_visible<'a>(project: &'a SpeechProject, right: &Block) -> Option<&'a Block> {
    project.chapters.iter().find_map(|chapter| {
        let at = chapter.blocks.iter().position(|b| b.id == right.id)?;
        chapter.blocks[..at].iter().rev().find(|b| !b.hidden)
    })
}

pub(super) fn previous_match<'a>(project: &'a SpeechProject, right: &Block) -> Option<Source<'a>> {
    match_pair(project, previous_visible(project, right)?, right)
}

fn match_pair<'a>(project: &'a SpeechProject, left: &'a Block, right: &Block) -> Option<Source<'a>> {
    if right.hidden || right.cut_previous || project.settings.timeline
        || project.engine_of(right) != crate::engines::models::DRAMA_TTS {
        return None;
    }
    let take = left.takes.iter().find(|t| Some(t.n) == left.active)?;
    let voice = project.voice_of(right)?;
    (left.speaker == right.speaker
        && project.voice_of(left).as_ref() == Some(&voice)
        && project.engine_of(left) == crate::engines::models::DRAMA_TTS
        && take.engine == crate::engines::models::DRAMA_TTS
        && take.voice == voice
        && same_review_language(project, left, right)
        && left.pause_ms.unwrap_or(project.settings.pause_same_ms) >= 0
        && !take.spoken.trim().is_empty()
        && take.cut.is_none()
        && !left.match_previous
        && take.alignment.is_none()
        && take.flawed.is_empty()
        && take.qc.as_ref().is_none_or(|qc| qc.ok()))
    .then_some((left, take))
}

/// Блок, чей дубль служит рефом продолжения: ближайший видимый выше с тем же голосом и выбранным дублем, что записал
/// слова, сказанные в дубле. Дубль без этой записи (озвученный до её появления) рефом не служит: транскрипт пришлось
/// бы собрать по нынешним правилам текста, а они могли смениться с тех пор, как дубль озвучен.
pub fn continuation_source<'a>(project: &'a SpeechProject, b: &Block) -> Option<(&'a Block, &'a Take)> {
    if b.match_previous {
        return previous_match(project, b);
    }
    if !project.settings.continuation {
        return None;
    }
    let voice = project.voice_of(b);
    let mut preceding = project.blocks().rev();
    preceding.find(|x| x.id == b.id)?;
    preceding.find_map(|src| {
        let (candidate, source) = recorded_source(project, src)?;
        (candidate == voice).then_some(source)
    })
}

type Source<'a> = (&'a Block, &'a Take);

fn recorded_source<'a>(project: &SpeechProject, block: &'a Block) -> Option<(Option<String>, Source<'a>)> {
    let active = block.active?;
    let take = block.takes.iter().find(|take| take.n == active)?;
    if block.hidden || take.alignment.is_some() || take.spoken.trim().is_empty() {
        return None;
    }
    let voice = project.voice_of(block);
    if take.voice != voice.as_deref().unwrap_or_default() || says_nothing_in(project, block) {
        return None;
    }
    Some((voice, (block, take)))
}

/// Build from the complete snapshot, even when the caller only needs keys for a filtered listing.
/// An approved take can be the reference of a later unapproved block, including across chapters.
pub(super) fn continuation_index(project: &SpeechProject) -> std::collections::HashMap<&str, Source<'_>> {
    let mut sources = std::collections::HashMap::new();
    let mut last = std::collections::HashMap::new();
    for chapter in &project.chapters {
        let mut previous = None;
        for block in &chapter.blocks {
            if block.match_previous {
                if let Some(source) = previous.and_then(|left| match_pair(project, left, block)) {
                    sources.insert(block.id.as_str(), source);
                }
            } else if project.settings.continuation {
                if let Some(&source) = last.get(&project.voice_of(block)) {
                    sources.insert(block.id.as_str(), source);
                }
            }
            if project.settings.continuation {
                if let Some((voice, source)) = recorded_source(project, block) {
                    last.insert(voice, source);
                }
            }
            if !block.hidden { previous = Some(block); }
        }
    }
    sources
}

/// Ключ синтеза блока: всё, от чего зависит звук. `engine` — движок и его модель с квантом.
pub fn synth_key(project: &SpeechProject, b: &Block, voice_tag: &str, engine: &str, ref_limit: f64, prep: &str) -> String {
    synth_key_with_version(project, b, voice_tag, engine, ref_limit, prep, KEY_VERSION, continuation_source(project, b), false)
}

/// Whether automatic stress changes synthesis for this block's effective language.
pub fn stress_applies(project: &SpeechProject, b: &Block, text: &str) -> bool {
    project.settings.auto_stress && crate::text::stress::is_russian(text, project.lang_of(b))
}

#[cfg(test)]
pub(crate) fn synth_key_v1(project: &SpeechProject, b: &Block, voice_tag: &str, engine: &str, ref_limit: f64, prep: &str) -> String {
    synth_key_with_version(project, b, voice_tag, engine, ref_limit, prep, LEGACY_KEY_VERSION, continuation_source(project, b), false)
}

pub(super) fn indexed_key(project: &SpeechProject, b: &Block, voice_tag: &str, engine: &str, ref_limit: f64, prep: &str, source: Option<Source<'_>>, legacy: bool, portable: bool) -> String {
    let version = if legacy { LEGACY_KEY_VERSION } else { KEY_VERSION };
    synth_key_with_version(project, b, voice_tag, engine, ref_limit, prep, version, source, portable)
}

fn synth_key_with_version(project: &SpeechProject, b: &Block, voice_tag: &str, engine: &str, ref_limit: f64, prep: &str, version: &str, source: Option<Source<'_>>, portable: bool) -> String {
    let p = project.params_of(b);
    let local = !crate::engines::is_cloud(project.engine_of(b));
    let seed = match p.seed_mode.as_str() {
        "fixed" => p.seed.to_string(),
        "inc" | "dec" if local => format!("{}:{}", p.seed_mode, p.seed),
        _ => "random".into(),
    };
    let mut h = blake3::Hasher::new();
    for part in [
        version,
        b.text.trim(),
        b.direction.trim(),
        voice_tag,
        engine,
        &format!("{:.3}|{}|{:.3}|{seed}|{ref_limit:.1}", p.temperature, p.top_k, p.top_p),
        project.lang_of(b),
    ] {
        h.update(part.as_bytes());
        h.update(b"\x1f");
    }
    // Preserve existing keys for standard settings. Only the engine that consumes an option keys it.
    if local {
        if project.engine_of(b) == crate::engines::supertonic::ENGINE {
            if p.steps != crate::engines::supertonic::DEFAULT_STEPS || p.speed != crate::engines::supertonic::DEFAULT_SPEED {
                h.update(format!("supertonic:{}:{}\x1f", p.steps, p.speed).as_bytes());
            }
        } else if p.max_tokens != 0 {
            h.update(format!("max_tokens:{}\x1f", p.max_tokens).as_bytes());
        }
        if [p.temperature, p.top_p].iter().any(|v| (v * 1000.0).round() / 1000.0 != *v) {
            h.update(format!("sampling:{}:{}\x1f", p.temperature, p.top_p).as_bytes());
        }
    }
    if stress_applies(project, b, &b.text) {
        h.update(b"auto-stress\x1f");
    }
    if b.match_previous {
        h.update(b"match-previous-v1\x1f");
        if let Some((src, take)) = source {
            // The archive remaps the predecessor's take key and library voice name after import.
            let (key, voice) = if portable { ("", "") } else { (take.key.as_str(), take.voice.as_str()) };
            for field in [src.id.as_str(), &src.text, &src.direction, &take.file, key, &take.spoken, voice, &take.engine] {
                h.update(&(field.len() as u64).to_le_bytes());
                h.update(field.as_bytes());
            }
            h.update(&take.n.to_le_bytes());
            h.update(&take.bytes.to_le_bytes());
        }
    } else if let Some(r) = &b.own_ref {
        h.update(format!("own-ref:{}:{}:{}\x1f", r.file, r.text.trim(), r.whole).as_bytes());
    } else if let Some((src, take)) = source {
        h.update(format!("continue:{}:{}\x1f", src.id, take.file).as_bytes());
    }
    if !prep.is_empty() {
        h.update(prep.as_bytes());
        h.update(b"\x1f");
    }
    if let (true, Some(a), Some(z)) = (project.settings.timeline, b.start, b.end) {
        h.update(format!("cue:{a:.3}:{z:.3}:{:.2}:{}\x1f", project.settings.max_stretch, project.settings.lead_into_silence).as_bytes());
    }
    h.finalize().to_hex()[..20].to_string()
}

/// A take whose kept edges moved is checked anew: the verdict left on it was about another part of its sound. The
/// active block's failure goes with that verdict: trimming a repaired tail away would otherwise leave the block failed
/// with a take no check can be asked for, so a person could not have it checked again.
pub fn reset_moved_checks(project: &mut SpeechProject, was: &SpeechProject) {
    let cuts: std::collections::BTreeMap<(&str, u32), Option<[f64; 2]>> =
        was.blocks().flat_map(|b| b.takes.iter().map(move |t| ((b.id.as_str(), t.n), t.cut))).collect();
    for chapter in &mut project.chapters {
        for block in &mut chapter.blocks {
            let id = block.id.clone();
            let active = block.active;
            let mut active_moved = false;
            for take in &mut block.takes {
                if cuts.get(&(id.as_str(), take.n)).copied().flatten() != take.cut {
                    take.qc = None;
                    if active == Some(take.n) {
                        active_moved = true;
                    }
                }
            }
            if active_moved {
                block.error = None;
            }
        }
    }
}

pub fn status(project: &SpeechProject, b: &Block, key: &str) -> &'static str {
    if says_nothing_in(project, b) || b.hidden {
        return "skipped";
    }
    let active = b.active.and_then(|n| b.takes.iter().find(|t| t.n == n));
    // A take the person listened to and approved is the block's voice: the check and the text having changed since do
    // not take it away — the approval is the reader's decision, and that take is what they want exported.
    if b.review == "approved" && active.is_some() {
        return "ready";
    }
    if b.error.as_ref().is_some_and(|e| e.key == key) {
        return "failed";
    }
    match active {
        None if b.takes.is_empty() => "pending",
        None => "stale",
        Some(t) if t.key == key => "ready",
        Some(_) => "stale",
    }
}

/// Whether a text has not a letter or a digit to say once its synthesis markup is left out: empty, a scene break such as
/// `* * *` or `—`, or pauses alone. Voicing makes nothing of it, so it is never waited for.
pub fn says_nothing(text: &str) -> bool {
    !crate::speech::text::visible(text).chars().any(char::is_alphanumeric)
}

/// Whether a block has no word its engine would say: besides an empty text, a Drama 3 direction in brackets alone is
/// nothing to voice. The block's engine decides that, so the filters that wait for a take, check it or export it ask this.
pub fn says_nothing_in(project: &SpeechProject, b: &Block) -> bool {
    says_nothing(&b.text) || crate::speech::text::speaks_nothing(&b.text, project.lang_of(b), project.engine_of(b))
}

/// The pause after the block before a scene break (`* * *`), which is no block of its own.
pub const SCENE_BREAK_MS: i64 = 1500;

/// The blocks of a text as `split_text_lines` cuts it; a line with nothing to say is no block: the block before it
/// keeps a scene's pause instead.
pub fn blocks_of(text: &str, narrator: &str, lines: Option<&str>) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::new();
    for (speaker, text) in split_text_lines(text, narrator, lines) {
        if says_nothing(&text) {
            if let Some(prev) = out.last_mut() {
                prev.pause_ms = Some(prev.pause_ms.unwrap_or(0).max(SCENE_BREAK_MS));
            }
            continue;
        }
        out.push(Block { id: new_id(), speaker, text, ..Default::default() });
    }
    out
}

/// Проект для окна: сам проект и по каждому блоку его ключ и статус.
/// Движок блока или персонажа: известный и локальный — облачный только тот, что выбран у проекта.
fn own_engine_ok(engine: &str, project_engine: &str, rules: &ValidationRules) -> Result<(), String> {
    match rules.engines.iter().find(|e| e.id == engine) {
        None => Err(format!("engine {engine:?} is not one of the studio's engines")),
        Some(e) if e.cloud && engine != project_engine => Err(format!("cloud engine {engine:?} is set up for the whole project only")),
        Some(_) => Ok(()),
    }
}

/// Прогноз до синтеза для блока по таймкодам: `fits`, `tight` (уложится ускорением) или `impossible` — по
/// оценке длины текста при темпе языка (механизм `dub_core::fit::verdict`).
pub fn fit_forecast(project: &SpeechProject, b: &Block) -> Option<&'static str> {
    let (true, Some(start), Some(end)) = (project.settings.timeline, b.start, b.end) else { return None };
    let timed: Vec<&Block> = project.blocks().filter(|x| !x.hidden && x.start.is_some()).collect();
    let next = timed.iter().position(|x| x.id == b.id).and_then(|i| timed.get(i + 1)).and_then(|x| x.start).unwrap_or(end + 3600.0);
    let rules = dub_core::fit::FitRules { speech_rate_on: false, qc_duration: true, max_stretch: project.settings.max_stretch, lead_into_silence: false };
    let slot = dub_core::fit::slot(start, end, start, next, &rules);
    let lang = if project.settings.lang == "auto" { if crate::text::stress::is_russian(&b.text, "auto") { "ru" } else { "en" } } else { project.settings.lang.as_str() };
    let est = dub_core::fit::estimate(&crate::speech::text::visible(&b.text), dub_core::fit::table_cps(lang));
    Some(match dub_core::fit::verdict(est, &slot, &rules) {
        dub_core::fit::Verdict::Fits => "fits",
        dub_core::fit::Verdict::Tight => "tight",
        dub_core::fit::Verdict::Impossible => "impossible",
    })
}

pub fn with_status(project: &SpeechProject, keys: &BTreeMap<String, String>) -> Value {
    let mut v = serde_json::to_value(project).unwrap_or(Value::Null);
    let st: serde_json::Map<String, Value> = project
        .blocks()
        .map(|b| {
            let key = keys.get(&b.id).cloned().unwrap_or_default();
            let mut entry = json!({ "state": status(project, b, &key), "key": key });
            if b.active.is_some() && matches!(project.lang_of(b), "" | "auto") {
                entry["review_lang"] = json!(review_language(project, b));
            }
            if let Some(fit) = fit_forecast(project, b) {
                entry["fit"] = json!(fit);
            }
            (b.id.clone(), entry)
        })
        .collect();
    v["status"] = Value::Object(st);
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_paragraph_between_blank_lines_stays_one_block_when_asked() {
        let long = format!("{} {} {}", "Первое предложение.".repeat(30), "Второе предложение.".repeat(30), "Третье.".repeat(30));
        let text = format!("{long}\n\nКороткий второй абзац.");
        let whole = from_blank_lines("Book", &text, "Narrator");
        assert_eq!(whole.blocks().count(), 2, "one block per paragraph");
        assert!(whole.blocks().next().unwrap().text.chars().count() > crate::speech::project::BLOCK_CHARS, "the long paragraph is not cut");
        let split = from_text("Book", &text, "Narrator");
        assert!(split.blocks().count() > 2, "the default split cuts the long paragraph");
    }

    #[test]
    fn copied_markdown_blank_line_markers_split_paragraphs() {
        let project = from_text("Book", "First line \\\n&#x20; \\\nSecond line", "Narrator");
        let texts: Vec<_> = project.blocks().map(|block| block.text.as_str()).collect();
        assert_eq!(texts, ["First line", "Second line"]);
    }

    #[test]
    fn blank_line_import_keeps_dialogue_speakers_and_scene_breaks() {
        let project = from_blank_lines("Book", "Alice: Hello.\nBob: Good morning.\n\n* * *\n\nAlice: Goodbye.\nBob: Bye.", "Narrator");
        let blocks: Vec<_> = project.blocks().collect();
        assert_eq!(blocks.iter().map(|block| (block.speaker.as_str(), block.text.as_str())).collect::<Vec<_>>(), [
            ("Alice", "Hello."),
            ("Bob", "Good morning."),
            ("Alice", "Goodbye."),
            ("Bob", "Bye."),
        ]);
        assert!(blocks[1].pause_ms.unwrap_or_default() >= SCENE_BREAK_MS);
    }

    #[test]
    fn blank_paragraphs_with_clear_speaker_labels_store_the_labels_as_speakers() {
        let project = from_blank_lines("Book", "Anna: Hello.\n\nBob: Hi.", "Narrator");
        let blocks: Vec<_> = project.blocks().collect();
        assert_eq!(blocks.iter().map(|block| block.speaker.as_str()).collect::<Vec<_>>(), vec!["Anna", "Bob"]);
        assert_eq!(blocks.iter().map(|block| block.text.as_str()).collect::<Vec<_>>(), vec!["Hello.", "Hi."]);
    }
    #[test]
    fn one_voice_speaks_every_block_with_the_project_s_and_keeps_the_cast() {
        let mut p = SpeechProject::default();
        p.settings.voice = Some("Рассказчик".into());
        p.cast.insert("Олег".into(), "Ливанов".into());
        p.cast_engines.insert("Олег".into(), "drama3".into());
        p.cast_params.insert("Олег".into(), crate::engines::tts_host::Params { temperature: 0.6, ..Default::default() });
        let b = Block { id: "b".into(), speaker: "Олег".into(), voice: Some("Свой".into()), text: "Раз.".into(), ..Default::default() };
        assert_eq!((p.voice_of(&b).as_deref(), p.engine_of(&b), p.params_of(&b).temperature), (Some("Свой"), "drama3", 0.6));
        p.settings.one_voice = true;
        assert_eq!((p.voice_of(&b).as_deref(), p.engine_of(&b), p.params_of(&b).temperature), (Some("Рассказчик"), "higgs", 1.0));
        assert_eq!(p.cast.get("Олег").map(String::as_str), Some("Ливанов"));
    }

    #[test]
    fn sampling_comes_from_the_block_then_the_speaker_then_the_project_and_keys_the_take() {
        let mut p = SpeechProject::default();
        let mut b = Block { id: "b".into(), speaker: "Олег".into(), text: "Раз.".into(), ..Default::default() };
        let key = |p: &SpeechProject, b: &Block| synth_key(p, b, "v", "higgs", 12.0, "");
        let plain = key(&p, &b);
        assert_eq!(p.params_of(&b).temperature, 1.0);
        p.cast_params.insert("Олег".into(), crate::engines::tts_host::Params { temperature: 0.6, ..Default::default() });
        assert_eq!(p.params_of(&b).temperature, 0.6);
        let by_speaker = key(&p, &b);
        b.params = Some(crate::engines::tts_host::Params { temperature: 1.3, ..Default::default() });
        assert_eq!(p.params_of(&b).temperature, 1.3);
        assert!(plain != by_speaker && by_speaker != key(&p, &b));
    }

    #[test]
    fn a_block_in_another_language_speaks_with_that_language_s_voice() {
        let mut p = SpeechProject::default();
        p.settings.lang = "ru".into();
        p.settings.voice = Some("Анна".into());
        p.settings.lang_voices.insert("en".into(), "Emma".into());
        let mut b = Block { speaker: "Рассказчик".into(), text: "Hello there.".into(), lang: "en".into(), ..Default::default() };
        assert_eq!((p.voice_of(&b).as_deref(), p.lang_of(&b)), (Some("Emma"), "en"));
        b.voice = Some("Boris".into());
        assert_eq!(p.voice_of(&b).as_deref(), Some("Boris"));
        let ru = Block { speaker: "Рассказчик".into(), text: "Привет.".into(), ..Default::default() };
        assert_eq!((p.voice_of(&ru).as_deref(), p.lang_of(&ru)), (Some("Анна"), "ru"));
    }

    #[test]
    fn paragraphs_become_blocks_and_long_ones_are_cut_at_sentences() {
        let long = "Предложение номер один здесь. ".repeat(30);
        let blocks = split_text(&format!("Первый абзац.\n\nВторой абзац\nв две строки.\n\n{long}"), "Рассказчик");
        assert_eq!(blocks[0], ("Рассказчик".to_string(), "Первый абзац.".to_string()));
        assert_eq!(blocks[1].1, "Второй абзац в две строки.");
        assert!(blocks.len() > 3 && blocks[2..].iter().all(|(_, t)| t.chars().count() <= BLOCK_CHARS && t.ends_with('.')));
    }

    #[test]
    fn a_dialog_keeps_its_speakers() {
        let blocks = split_text("Анна: Привет!\n[Борис] Здравствуй.\nкак дела?\nАнна: Хорошо.", "Рассказчик");
        assert_eq!(blocks, vec![
            ("Анна".to_string(), "Привет!".to_string()),
            ("Борис".to_string(), "Здравствуй. как дела?".to_string()),
            ("Анна".to_string(), "Хорошо.".to_string()),
        ]);
    }

    /// A book's scene breaks (`* * *`) are a pause after the block before them, not blocks voicing makes nothing of;
    /// such a block already in a project is skipped, not waited for.

    #[test]
    fn a_whole_paragraph_split_keeps_a_scene_break_as_a_pause() {
        let p = from_blank_lines("t", "Первый абзац.\n\n* * *\n\nВторой абзац.", "Рассказчик");
        let blocks: Vec<&Block> = p.blocks().collect();
        assert_eq!(blocks.len(), 2, "the scene break is no block to voice");
        assert_eq!(blocks[0].pause_ms, Some(SCENE_BREAK_MS), "the break spaces the block before it");
    }
    #[test]
    fn a_scene_break_is_a_pause_not_a_block_to_voice() {
        let blocks = blocks_of("Первая сцена кончилась.\n\n* * *\n\nВторая началась.\n\n—\n\nИ кончилась.", "Р", None);
        let texts: Vec<&str> = blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(texts, ["Первая сцена кончилась.", "Вторая началась.", "И кончилась."]);
        assert_eq!(blocks[0].pause_ms, Some(SCENE_BREAK_MS));
        assert_eq!(blocks[1].pause_ms, Some(SCENE_BREAK_MS));
        assert_eq!(blocks[2].pause_ms, None);
        assert!(blocks_of("* * *\n\nНачало.", "Р", None).len() == 1, "a break before any block is the chapter's own pause");
        let p = from_text("t", "Начало.", "Р");
        let old = Block { text: "* * *".into(), ..Default::default() };
        assert_eq!(status(&p, &old, "k"), "skipped");
        assert_eq!(status(&p, &Block { text: "1945".into(), ..Default::default() }, "k"), "pending", "a number is said");
    }

    #[test]
    fn one_line_with_a_colon_is_a_phrase_not_a_dialog() {
        assert_eq!(split_text("Проверка релиза: озвучка работает.", "Рассказчик"), vec![("Рассказчик".to_string(), "Проверка релиза: озвучка работает.".to_string())]);
        assert_eq!(split_text("Анна: Привет!\nБорис: Здравствуй.", "Рассказчик").len(), 2, "two named lines are still a dialog");
    }

    #[test]
    fn a_narrator_paragraph_after_a_line_is_the_narrator_s() {
        let blocks = split_text("Анна: Круассан? Ладно, прощаю.\n\nОлег улыбнулся и сел напротив.\n\nОлег: Спасибо.", "Рассказчик");
        assert_eq!(blocks, vec![
            ("Анна".to_string(), "Круассан? Ладно, прощаю.".to_string()),
            ("Рассказчик".to_string(), "Олег улыбнулся и сел напротив.".to_string()),
            ("Олег".to_string(), "Спасибо.".to_string()),
        ]);
    }

    #[test]
    fn a_line_by_line_dialog_keeps_its_speakers() {
        let p = from_lines("x", "Анна: Ты опоздал.\nОлег: Автобус.\nОна вздохнула.", "Рассказчик");
        let got: Vec<(String, String)> = p.chapters[0].blocks.iter().map(|b| (b.speaker.clone(), b.text.clone())).collect();
        assert_eq!(got, vec![
            ("Анна".to_string(), "Ты опоздал.".to_string()),
            ("Олег".to_string(), "Автобус.".to_string()),
            ("Рассказчик".to_string(), "Она вздохнула.".to_string()),
        ]);
        let prose = from_lines("x", "Встреча в 12:00.\nВзять с собой: паспорт.\nНе опаздывать.", "Р");
        assert!(prose.chapters[0].blocks.iter().all(|b| b.speaker == "Р" && !b.text.is_empty()));
        assert_eq!(prose.chapters[0].blocks[1].text, "Взять с собой: паспорт.");
    }

    #[test]
    fn a_chinese_dialog_with_full_width_colons_keeps_its_speakers() {
        let parts = split_text_lines("安娜：你听说了吗？\n博文：听说了。", "Narrator", None);
        assert_eq!(parts, vec![("安娜".to_string(), "你听说了吗？".to_string()), ("博文".to_string(), "听说了。".to_string())]);
        let latin = split_text_lines("See http://example.com for it.\nAnd more prose.", "Narrator", None);
        assert!(latin.iter().all(|(who, _)| who == "Narrator"), "{latin:?}");
    }

    #[test]
    fn a_colon_in_prose_does_not_make_a_dialog() {
        let blocks = split_text("Встреча в 12:00 у входа.\nВзять с собой: паспорт, билеты.\nНе опаздывать.\nВсё.", "Р");
        assert!(blocks.iter().all(|(s, _)| s == "Р"));
    }

    #[test]
    fn status_follows_the_key_of_the_active_take() {
        let p = from_text("t", "Да", "Р");
        let mut b = Block { id: "b".into(), text: "Да".into(), ..Default::default() };
        assert_eq!(status(&p, &b, "k1"), "pending");
        b.takes.push(Take { n: 1, key: "k1".into(), ..Default::default() });
        b.active = Some(1);
        assert_eq!(status(&p, &b, "k1"), "ready");
        assert_eq!(status(&p, &b, "k2"), "stale");
        b.error = Some(BlockError { key: "k2".into(), text: "x".into() });
        assert_eq!(status(&p, &b, "k2"), "failed");
        b.error = Some(BlockError { key: "k1".into(), text: "the check heard other words".into() });
        assert_eq!(status(&p, &b, "k1"), "failed", "a take the check turned down keeps the block from export");
        b.review = "approved".into();
        assert_eq!(status(&p, &b, "k1"), "ready", "until the person approves it by ear");
        assert_eq!(status(&p, &b, "k2"), "ready", "an approved take is kept when the text changed since: the reader approved it");
        b.error = Some(BlockError { key: "k2".into(), text: "the check heard other words".into() });
        assert_eq!(status(&p, &b, "k2"), "ready", "the check that turned it down does not outrank the reader either");
        b.active = None;
        b.error = None;
        assert_eq!(status(&p, &b, "k2"), "stale", "an approval without an active take does not make one");
        b.active = Some(1);
        b.hidden = true;
        assert_eq!(status(&p, &b, "k2"), "skipped");
    }

    #[test]
    fn the_key_changes_with_what_changes_the_sound() {
        let mut p = from_text("t", "Привет.", "Р");
        let b = p.chapters[0].blocks[0].clone();
        let k = synth_key(&p, &b, "v1", "higgs:q8_0", 12.0, "");
        assert_eq!(k, synth_key(&p, &b, "v1", "higgs:q8_0", 12.0, ""));
        assert_ne!(k, synth_key(&p, &b, "v2", "higgs:q8_0", 12.0, ""));
        assert_ne!(k, synth_key(&p, &b, "v1", "higgs:q6_k", 12.0, ""));
        p.settings.params.temperature = 0.7;
        assert_ne!(k, synth_key(&p, &b, "v1", "higgs:q8_0", 12.0, ""));
        let mut b2 = b.clone();
        b2.pause_ms = Some(900);
        p.settings.params.temperature = 1.0;
        assert_eq!(k, synth_key(&p, &b2, "v1", "higgs:q8_0", 12.0, ""), "a pause is silence, it does not change the clip");
    }

    #[test]
    fn a_block_speaks_with_its_own_engine_then_its_speakers_then_the_projects() {
        let mut p = from_text("t", "Раз.\n\nДва.\n\nТри.", "Р");
        p.settings.engine = "higgs".into();
        p.chapters[0].blocks[1].speaker = "Анна".into();
        p.cast_engines.insert("Анна".into(), crate::engines::supertonic::ENGINE.into());
        p.chapters[0].blocks[2].speaker = "Анна".into();
        p.chapters[0].blocks[2].engine = Some(crate::engines::qwen_tts::ENGINE.into());
        let b = &p.chapters[0].blocks;
        assert_eq!((p.engine_of(&b[0]), p.engine_of(&b[1]), p.engine_of(&b[2])), ("higgs", crate::engines::supertonic::ENGINE, crate::engines::qwen_tts::ENGINE));
        assert!(crate::speech::validate(&p).is_ok());
        p.chapters[0].blocks[0].engine = Some("openrouter".into());
        assert!(crate::speech::validate(&p).is_err(), "a cloud engine is set up for the whole project only");
        p.chapters[0].blocks[0].engine = Some("nope".into());
        assert!(crate::speech::validate(&p).is_err());
    }

    #[test]
    fn validation_refuses_repeated_ids_and_dangling_takes() {
        let mut p = from_text("t", "Раз.\n\nДва.", "Р");
        assert!(crate::speech::validate(&p).is_ok());
        let id = p.chapters[0].blocks[0].id.clone();
        p.chapters[0].blocks[1].id = id;
        assert!(crate::speech::validate(&p).is_err());
        let mut p = from_text("t", "Раз.", "Р");
        p.chapters[0].blocks[0].active = Some(3);
        assert!(crate::speech::validate(&p).unwrap_err().contains("take 3"));
    }

    #[test]
    fn a_clips_mix_gains_then_fades_in_and_out_over_its_length() {
        let mut x = vec![0.5f32; 1000];
        Mix { gain_db: 6.0, fade_in: 0.1, fade_out: 0.2 }.apply(&mut x, 1000);
        let g = 10f32.powf(6.0 / 20.0) * 0.5;
        assert_eq!(x[0], 0.0);
        assert!((x[50] - g * 0.5).abs() < 1e-4, "{}", x[50]);
        assert!((x[500] - g).abs() < 1e-4);
        assert!((x[899] - g * 100.0 / 200.0).abs() < 1e-2, "{}", x[899]);
        assert_eq!(x[999], 0.0);
        let mut flat = vec![0.5f32; 10];
        Mix::default().apply(&mut flat, 1000);
        assert!(flat.iter().all(|v| *v == 0.5));
        let mut p = SpeechProject::default();
        p.chapters.push(Chapter { id: "c".into(), title: String::new(), blocks: vec![Block { id: "b".into(), text: "Да.".into(), mix: Mix { gain_db: 30.0, ..Mix::default() }, ..Default::default() }] });
        assert!(crate::speech::validate(&p).unwrap_err().contains("gain"));
    }

    #[test]
    fn a_take_whose_edges_moved_is_checked_anew() {
        let mut p = from_text("t", "Привет.", "Р");
        p.chapters[0].blocks[0].takes.push(Take { n: 1, cut: None, qc: Some(Default::default()), ..Default::default() });
        p.chapters[0].blocks[0].active = Some(1);
        let mut next = p.clone();
        reset_moved_checks(&mut next, &p);
        assert!(next.chapters[0].blocks[0].takes[0].qc.is_some(), "an untouched take keeps its check");
        // блок стоит failed с причиной проверки старого звука; срез изменил звук — причина уходит вместе с вердиктом
        next.chapters[0].blocks[0].error = Some(BlockError { key: "k".into(), text: "the check heard other words".into() });
        next.chapters[0].blocks[0].takes[0].cut = Some([0.1, 0.9]);
        reset_moved_checks(&mut next, &p);
        assert!(next.chapters[0].blocks[0].takes[0].qc.is_none(), "a moved cut drops the verdict about the old edges");
        assert!(next.chapters[0].blocks[0].error.is_none(), "the failure about the old edges goes with the verdict: the block can be checked again");
        // чужой дубль сдвинулся — причина провала активного не трогается
        next.chapters[0].blocks[0].error = Some(BlockError { key: "k".into(), text: "x".into() });
        next.chapters[0].blocks[0].active = Some(2);
        next.chapters[0].blocks[0].takes.push(Take { n: 2, cut: None, qc: Some(Default::default()), ..Default::default() });
        let was = next.clone();
        next.chapters[0].blocks[0].takes[0].cut = Some([0.0, 0.5]);
        reset_moved_checks(&mut next, &was);
        assert!(next.chapters[0].blocks[0].error.is_some(), "a failure of the active take stays when another take moved");
    }

    #[test]
    fn a_marked_text_opens_a_chapter_at_each_mark() {
        let text = "# Глава первая\nПервый абзац.\n\nВторой абзац.\n# Глава вторая\nТретий абзац.\n---\nЧетвёртый абзац.";
        let project = from_marked_text("Книга", text, "Рассказчик");
        assert_eq!(project.chapters.len(), 3, "a chapter per mark");
        assert_eq!(project.chapters[0].title, "Глава первая");
        assert_eq!(project.chapters[0].blocks.len(), 2);
        assert_eq!(project.chapters[1].title, "Глава вторая");
        assert_eq!(project.chapters[1].blocks.len(), 1);
        assert_eq!(project.chapters[2].title, "");
        assert_eq!(project.chapters[2].blocks.len(), 1);
        let one = from_marked_text("Книга", "Просто текст без марок.", "Рассказчик");
        assert_eq!(one.chapters.len(), 1, "no mark, one chapter");
        assert_eq!(one.chapters[0].blocks.len(), 1);
    }

    #[test]
    fn a_marked_text_with_windows_line_endings_keeps_chapters_and_blocks() {
        let text = "# Глава первая\r\nПервый абзац.\r\n\r\nВторой абзац.\r\n---\r\nТретий абзац.\r\n";
        let project = from_marked_text("Книга", text, "Рассказчик");
        assert_eq!(project.chapters.len(), 2, "CRLF lines are markers too");
        assert_eq!(project.chapters[0].title, "Глава первая");
        assert_eq!(project.chapters[0].blocks.len(), 2);
        assert_eq!(project.chapters[1].title, "");
        assert_eq!(project.chapters[1].blocks[0].text, "Третий абзац.");
    }

    #[test]
    fn a_marked_text_with_bare_cr_line_endings_keeps_chapters_and_blocks() {
        let project = from_marked_text("Книга", "# Первая\rТекст.\r---\rПродолжение.", "Рассказчик");
        assert_eq!(project.chapters.len(), 2);
        assert_eq!(project.chapters[0].title, "Первая");
        assert_eq!(project.chapters[0].blocks[0].text, "Текст.");
        assert_eq!(project.chapters[1].title, "");
        assert_eq!(project.chapters[1].blocks[0].text, "Продолжение.");
    }

    #[test]
    fn a_text_of_markers_alone_opens_one_empty_block() {
        let mut project = from_marked_text("Книга", "# Глава первая\n# Глава вторая\n---\n", "Рассказчик");
        assert!(project.chapters.is_empty(), "a marker with no text under it opens no chapter");
        ensure_first_block(&mut project, "Рассказчик");
        assert_eq!(project.chapters.len(), 1);
        assert_eq!(project.chapters[0].blocks.len(), 1);
        assert_eq!(project.chapters[0].blocks[0].text, "", "the markers are not read aloud");
        assert_eq!(project.chapters[0].blocks[0].speaker, "Рассказчик");
    }

    #[test]
    fn each_imported_file_is_a_chapter_cut_by_the_split() {
        let files = vec![
            ("глава-1.txt".to_string(), "Первый абзац. Второй абзац.".to_string()),
            ("глава-2.txt".to_string(), "Третий абзац.\n\nЧетвёртый абзац.".to_string()),
        ];
        let project = from_files_split("Книга", &files, "Рассказчик", "paragraphs");
        assert_eq!(project.chapters.len(), 2, "a chapter per file");
        assert_eq!(project.chapters[0].title, "глава-1");
        assert_eq!(project.chapters[0].blocks.len(), 1, "a short paragraph stays one block, as at creation");
        assert_eq!(project.chapters[1].blocks.len(), 2, "the blank line starts another block");
        assert_eq!(project.chapters[1].blocks[0].note, "", "the chapter names the file, the block does not");
        let lines = from_files_split("Книга", &files, "Рассказчик", "lines");
        assert_eq!(lines.chapters[0].blocks.len(), 1, "lines mode: a single line is one block");
        assert_eq!(lines.chapters[1].blocks.len(), 2, "lines mode: one block per non-empty line");
        let crlf = vec![("глава-3.txt".to_string(), "Первый абзац.\r\n\r\nВторой абзац.".to_string())];
        let windows = from_files_split("Книга", &crlf, "Рассказчик", "paragraphs");
        assert_eq!(windows.chapters[0].blocks.len(), 2, "Windows line endings split paragraphs too");
        let empty = vec![("пусто.txt".to_string(), " \r\n ".to_string())];
        let mut none = from_files_split("Книга", &empty, "Рассказчик", "paragraphs");
        assert!(none.chapters.is_empty(), "an empty file makes no chapter");
        ensure_first_block(&mut none, "Рассказчик");
        assert_eq!(none.chapters.len(), 1);
        assert_eq!(none.chapters[0].blocks.len(), 1);
        assert_eq!(none.chapters[0].blocks[0].text, "");
    }
    #[test]
    fn a_replaced_text_is_split_by_the_asked_mode() {
        let text = "Первый абзац.\n\nВторой абзац.";
        assert_eq!(chapters_from_text(text, "paragraphs", "Н", "").first().map_or(0, |c| c.blocks.len()), 2);
        assert_eq!(chapters_from_text(text, "blank", "Н", "").first().map_or(0, |c| c.blocks.len()), 2);
        assert_eq!(chapters_from_text("Один\nДва", "lines", "Н", "").first().map_or(0, |c| c.blocks.len()), 2);
        assert!(chapters_from_text("   ", "paragraphs", "Н", "").is_empty(), "an empty text clears the project");
        assert_eq!(chapters_from_text(text, "paragraphs", "Н", "").len(), 1, "one chapter, as the replacing text gives");
    }

    #[test]
    fn an_old_project_without_autoplay_keeps_it_off() {
        let json = r#"{"kind":"speech","version":1,"name":"Book","created":0,"settings":{},"chapters":[]}"#;
        let project: SpeechProject = serde_json::from_str(json).unwrap();
        assert!(!project.settings.autoplay, "a project saved before the setting existed does not start playing");
    }

    #[test]
    fn a_book_pasted_with_windows_line_endings_splits_the_same() {
        let crlf = "Первый абзац.\r\n\r\nВторой абзац.";
        assert_eq!(from_blank_lines("b", crlf, "Н").blocks().count(), 2, "two paragraphs with CRLF stay two blocks");
        assert_eq!(from_text("b", crlf, "Н").blocks().count(), 2, "the paragraph split reads CRLF too");
        assert_eq!(
            split_text(crlf, "Н"),
            vec![("Н".to_string(), "Первый абзац.".to_string()), ("Н".to_string(), "Второй абзац.".to_string())]
        );
    }

    #[test]
    fn a_blank_line_of_spaces_or_a_non_breaking_space_separates_the_paragraphs() {
        for text in ["A\n \nB", "A\n\u{a0}\nB"] {
            let blocks: Vec<String> = from_blank_lines("b", text, "Н").blocks().map(|b| b.text.clone()).collect();
            assert_eq!(blocks, vec!["A".to_string(), "B".to_string()], "{text:?}");
            assert_eq!(from_text("b", text, "Н").blocks().count(), 2, "the paragraph split reads such a blank line too: {text:?}");
        }
    }
}
