//! Проект Speech: `workspace/<pid>/project.json` вида `speech` — главы из блоков (спикер, голос, текст, указание,
//! пауза после, дубли), состав «спикер → голос» и настройки синтеза. Статус блока выводится, а не хранится: ключ
//! синтеза (текст для синтеза, голос и его файлы, движок, квант, параметры, язык) сравнивается с ключом выбранного
//! дубля — совпал `ready`, нет `stale`, дублей нет `pending`, последняя ошибка на этом ключе `failed`.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::engines::tts_host::Params;
use crate::performance::types;

#[cfg(test)]
pub(super) mod model_profile_tests;

pub(crate) use crate::platform::ids::new_id;
pub(crate) use crate::platform::time::unix_seconds as now;
pub(crate) use crate::platform::workspace::is_pid;

pub const KIND: &str = "speech";
/// Поднимать при смене правил текста или синтеза, меняющей звучание уже озвученного.
const KEY_VERSION: &str = "speech-key-v2";

#[cfg(test)]
mod approval_tests;
#[cfg(test)]
mod boundary_tests;
mod performance_document;
#[cfg(test)]
mod performance_document_tests;
/// Длиннее этого блок режется по предложениям: длинный текст Higgs читает хуже и дольше ждать ошибку.
pub const BLOCK_CHARS: usize = 400;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct BlockCharsSummary {
    pub limit: usize,
    pub max: usize,
    pub over: usize,
}

impl BlockCharsSummary {
    pub(crate) fn new(limit: usize) -> Self {
        Self { limit, max: 0, over: 0 }
    }

    pub(crate) fn include(&mut self, text: &str) {
        let len = text.chars().count();
        self.max = self.max.max(len);
        if len > self.limit {
            self.over += 1;
        }
    }
}

pub(crate) fn block_chars_summary<'a>(blocks: impl IntoIterator<Item = &'a Block>, limit: usize) -> BlockCharsSummary {
    let mut summary = BlockCharsSummary::new(limit);
    for block in blocks {
        summary.include(&block.text);
    }
    summary
}

pub(crate) fn parse_block_chars(value: Option<&Value>) -> Result<Option<usize>, String> {
    let invalid = || format!("block_chars must be a whole number from 1 to {}", usize::MAX);
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number
            .as_u64()
            .and_then(|value| usize::try_from(value).ok())
            .filter(|value| *value > 0)
            .map(Some)
            .ok_or_else(invalid),
        Some(_) => Err(invalid()),
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum TakeOrigin {
    Rendered {
        app_version: String,
        engine: String,
        model: String,
        weights: WeightOrigin,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        manifest_revisions: Vec<String>,
        voice: VoiceOrigin,
        language: Option<String>,
        direction_digest: Option<String>,
        engine_speed: Option<f64>,
        rates: Vec<f64>,
        /// Unicode scalar count per rate run in the concatenated engine requests,
        /// excluding separators added only for display. Absent in older snapshots.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        rate_chars: Vec<usize>,
        fit_stretch: f64,
    },
    Partial,
    Unverified {
        #[serde(skip)]
        claim: Option<Box<TakeOrigin>>,
    },
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum WeightOrigin {
    NotApplicable,
    Unknown,
    Verified { sha256: Vec<String> },
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum VoiceOrigin {
    NoReference,
    Cloud { id: Option<String> },
    Preset { id: String },
    OwnRef { audio_revision: String },
    Continuation { audio_revision: String },
    Library {
        audio_revision: String,
        reference_revision: String,
        source_revision: Option<String>,
        restrictions: Restrictions,
    },
    Unknown,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Restrictions {
    Unknown,
    Attribution,
    NonCommercial,
    OtherTerms,
    DeclaredAttribution,
    DeclaredNonCommercial,
    DeclaredOtherTerms,
}

fn read_origin<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<TakeOrigin>, D::Error> {
    let Some(value) = Option::<Value>::deserialize(input)? else { return Ok(None) };
    // Packages deserialize the same project type as the workspace. A claim must not
    // survive a save as evidence until the workspace loader has admitted it.
    let claim = match serde_json::from_value::<TakeOrigin>(value) {
        Ok(origin) if matches!(origin, TakeOrigin::Partial) || origin.safe_render() => Some(Box::new(origin)),
        _ => None,
    };
    Ok(Some(TakeOrigin::Unverified { claim }))
}

impl TakeOrigin {
    pub(super) fn cloud_model_id(model: &str) -> bool {
        model.len() <= 128 && model.split('/').count() <= 2 && model.split('/').all(|part| {
            part.starts_with(|c: char| c.is_ascii_alphanumeric())
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
        })
    }

    pub(super) fn language_code(value: &str) -> Option<String> {
        let mut parts = value.split(['-', '_']);
        let lang = parts.next()?;
        if !(2..=3).contains(&lang.len()) || !lang.bytes().all(|b| b.is_ascii_alphabetic()) {
            return None;
        }
        let mut code = lang.to_ascii_lowercase();
        if let Some(region) = parts.next() {
            if region.len() != 2 || !region.bytes().all(|b| b.is_ascii_alphabetic()) || parts.next().is_some() {
                return None;
            }
            code.push('-');
            code.push_str(&region.to_ascii_uppercase());
        }
        Some(code)
    }

    pub(super) fn safe_render(&self) -> bool {
        let Self::Rendered {
            app_version, engine, model, weights, manifest_revisions, voice, language,
            direction_digest, engine_speed, rates, rate_chars, fit_stretch,
        } = self else { return false };
        let hex = |s: &str, len| s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit());
        let digest = |s: &str| s.strip_prefix("blake3:").is_some_and(|s| hex(s, 64));
        let cloud = crate::engines::is_cloud(engine);
        let known_model = if cloud {
            Self::cloud_model_id(model)
        } else {
            model == "drama3" && engine == model || model.split_once(':').is_some_and(|(id, quant)|
                id == engine && matches!(quant, "q8_0" | "q6_k" | "q4_k_m" | "Q8_0" | "Q4_K_M" | "int8"))
        };
        let safe_voice = match voice {
            VoiceOrigin::Cloud { id } => cloud && id.as_deref().is_none_or(digest),
            VoiceOrigin::Preset { id } => !cloud && digest(id),
            VoiceOrigin::Library { audio_revision, reference_revision, source_revision, .. } =>
                !cloud && hex(audio_revision, 64) && hex(reference_revision, 64)
                    && source_revision.as_deref().is_none_or(|s| hex(s, 40)),
            VoiceOrigin::OwnRef { audio_revision } | VoiceOrigin::Continuation { audio_revision } =>
                !cloud && hex(audio_revision, 64),
            VoiceOrigin::NoReference | VoiceOrigin::Unknown => !cloud,
        };
        static ENGINES: LazyLock<Vec<&'static str>> =
            LazyLock::new(|| crate::engines::all().into_iter().map(|engine| engine.id).collect());
        app_version.starts_with(|c: char| c.is_ascii_digit()) && app_version.len() <= 64
            && app_version.bytes().all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b))
            && ENGINES.contains(&engine.as_str()) && (known_model || digest(model)) && safe_voice
            && match weights {
                WeightOrigin::NotApplicable => cloud,
                WeightOrigin::Unknown => !cloud,
                WeightOrigin::Verified { sha256 } => !cloud && !sha256.is_empty() && sha256.iter().all(|s| hex(s, 64)),
            }
            && manifest_revisions.iter().all(|s| hex(s, 40))
            && language.as_deref().is_none_or(|s| Self::language_code(s).as_deref() == Some(s))
            && direction_digest.as_deref().is_none_or(digest)
            && engine_speed.is_none_or(|s| s.is_finite() && s > 0.0)
            && !rates.is_empty() && rates.iter().all(|r| r.is_finite() && *r > 0.0)
            && (rate_chars.is_empty() || (rate_chars.len() == rates.len() && !rate_chars.contains(&0)))
            && fit_stretch.is_finite() && *fit_stretch > 0.0
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Take {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) drama_ipa_receipt: Option<super::drama_ipa_receipt::Receipt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alignment_trial: Option<AlignmentTrial>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched_audio: Option<String>,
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
    /// Digest of the imported audio until mandatory recognition commits its verdict.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_recording: Option<String>,
    /// Текст блока, по которому озвучен дубль: к нему можно вернуться вместе с дублем.
    pub text: String,
    /// A pre-history snapshot may still omit this text after it has been frozen.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub text_inferred: bool,
    /// None permits transcript reconstruction from recorded text. An event or
    /// a legacy recording without transcript evidence has no words to supply.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spoken_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spoken_lang: Option<String>,
    pub direction: String,
    /// Параметры, с которыми сделан дубль (для истории и повтора).
    pub top_k: u32,
    pub top_p: f64,
    pub max_tokens: u32,
    pub voice: String,
    pub engine: String,
    #[serde(default, deserialize_with = "read_origin", skip_serializing_if = "Option::is_none")]
    pub origin: Option<TakeOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comparison: Option<Comparison>,
    /// Recording input of a content-bound retake. Not an origin claim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_recording: Option<String>,
    /// Prepared input for name-only migration of a metadata key. This
    /// does not attest to the reference consumed by a synthesis host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_recording: Option<String>,
    #[serde(default, skip_serializing_if = "RecordingRename::untrusted")]
    pub recording_rename: Option<RecordingRename>,
    /// Подгонка под реплику: ускорение, на сколько секунд начат раньше, не влез и с ускорением.
    pub fit_stretch: f64,
    pub fit_lead: f64,
    pub fit_over: bool,
    /// The tempo the engine wrote the take at, a multiple of its usual one: a fragment spliced into this take is
    /// voiced at it too, so its sound does not stand beside the retained words at another pace.
    #[serde(default = "native_speed_one", skip_serializing_if = "native_speed_is_one")]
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
    /// Размер файла дубля при записи; 0 — не записан (дубли старых проектов), файл тогда не сверяется.
    #[serde(skip_serializing_if = "is_zero")]
    pub bytes: u64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

fn native_speed_one() -> f64 {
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

pub(super) fn recording_file(file: &str) -> bool {
    super::naming::safe_file(file) && !file.contains([':', '\0']) && !file.ends_with(['.', ' '])
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct WordNote {
    pub quote: String,
    pub note: String,
    pub marker: String,
}

// A projected block omits own_ref, whereas the editor sends null to clear it.
// Keep the distinction only until reconciliation, without buffering every take as JSON.
macro_rules! block_fields {
    ($( $(#[$attr:meta])* pub $field:ident: $ty:ty, )*) => {
        #[derive(Serialize, Clone, Debug, Default)]
        pub struct Block {
            pub id: String,
            pub speaker: String,
            pub voice: Option<String>,
            #[serde(skip_serializing_if = "Option::is_none")]
            pub own_ref: Option<OwnRef>,
            #[serde(skip)]
            pub(crate) own_ref_cleared: bool,
            /// Absent keeps the legacy params.seed; null follows the project's base.
            #[serde(skip_serializing_if = "Option::is_none")]
            pub seed_override: Option<Option<u64>>,
            $( $(#[$attr])* pub $field: $ty, )*
        }

        // Field presence is a PUT instruction, not chapter metadata.
        impl PartialEq for Block {
            fn eq(&self, other: &Self) -> bool {
                self.id == other.id && self.speaker == other.speaker
                    && self.voice == other.voice && self.own_ref == other.own_ref
                    && self.seed_override == other.seed_override
                    $( && self.$field == other.$field )*
            }
        }

        impl<'de> Deserialize<'de> for Block {
            fn deserialize<D: serde::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
                #[derive(Deserialize, Default)]
                #[serde(default)]
                struct Input {
                    id: String,
                    speaker: String,
                    voice: Option<String>,
                    #[serde(deserialize_with = "types::present")]
                    own_ref: Option<Option<OwnRef>>,
                    #[serde(deserialize_with = "types::present")]
                    seed_override: Option<Option<u64>>,
                    $( $field: $ty, )*
                }
                let Input { id, speaker, voice, own_ref, seed_override, $( $field, )* } = Input::deserialize(input)?;
                if seed_override.flatten().is_some_and(|seed| seed >= crate::engines::tts_host::SEED_RANGE) {
                    return Err(serde::de::Error::custom("seed_override must be in 0..=2147483647"));
                }
                let mut block = Self {
                    id, speaker, voice,
                    own_ref_cleared: matches!(own_ref, Some(None)),
                    own_ref: own_ref.flatten(),
                    seed_override,
                    $( $field, )*
                };
                if block.params.is_none() {
                    block.seed_override = None;
                }
                Ok(block)
            }
        }
    };
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Alignment {
    pub target: String,
    pub source: String,
    pub baseline_wpm: Option<f64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AlignmentTrial {
    pub link: Option<Alignment>,
    pub inputs: String,
    pub audio: String,
}

block_fields! {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub match_previous: Option<Alignment>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approved_take: Option<u32>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub approved_take_inferred: bool,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) model_profile: Option<crate::engines::profiles::ProfileSelection>,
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

/// A vote selects render inputs, not a permanent readiness verdict. The live
/// key still has to match the recording, just as for ordinary synthesis.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Comparison {
    pair: String,
    index: usize,
    side: AbSide,
    block_voice: Option<String>,
    one_voice: bool,
    project_engine: String,
    project_voice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    renamed_inheritance: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    original_ref: Option<String>,
    // A portable input constraint, never authority to migrate a render key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recording_revision: Option<String>,
    #[serde(default, skip_serializing_if = "ComparisonVoice::untrusted")]
    library: Option<ComparisonVoice>,
}

/// An inactive ordinary take can use a different key format from the
/// selected recording. Only a local rename can authorize checking its old key.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct RecordingRename {
    pub(super) from: String,
    pub(super) key: String,
    #[serde(skip)]
    pub(super) trusted: bool,
}

impl RecordingRename {
    fn untrusted(value: &Option<Self>) -> bool {
        value.as_ref().is_none_or(|rename| !rename.trusted)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct ComparisonVoice {
    name: String,
    inputs: String,
    renamed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    before_rename: Option<String>,
    #[serde(skip)]
    trusted: bool,
    #[serde(skip)]
    checking_rename: bool,
}

impl ComparisonVoice {
    fn untrusted(value: &Option<Self>) -> bool {
        value.as_ref().is_none_or(|v| !v.trusted)
    }
}

impl Comparison {
    pub(super) fn rendered(
        pair: &str, index: usize, side: &AbSide, project: &SpeechProject, block: &Block, take: &Take,
        library: Option<(String, String, String)>,
    ) -> Self {
        Self {
            pair: pair.into(), index, side: AbSide { take: take.n, ..side.clone() },
            block_voice: side.voice.clone().or_else(|| block.voice.clone()), one_voice: project.settings.one_voice,
            project_engine: project.settings.engine.clone(), project_voice: project.settings.voice.clone(),
            recording_revision: library.as_ref().map(|(_, _, revision)| revision.clone()),
            library: library.map(|(name, inputs, _)| ComparisonVoice {
                name, inputs, renamed: false, before_rename: None, trusted: true, checking_rename: false,
            }),
            original_ref: Self::reference_id(block),
            renamed_inheritance: None,
        }
    }

    fn reference_id(block: &Block) -> Option<String> {
        block.own_ref.as_ref().map(|r| {
            blake3::hash(&serde_json::to_vec(r).expect("recording reference")).to_hex().to_string()
        })
    }

    fn matches(&self, take: &Take) -> bool {
        self.side.take == take.n && take.source == "ab" && !self.pair.is_empty()
            && !crate::engines::is_cloud(&self.side.engine)
            && crate::engines::get(&self.side.engine).is_some()
    }

    // Package import remaps the vote and the recording's display name together.
    // An edit to a vote alone cannot change which recording a side names.
    fn matches_side(&self, side: &AbSide, take: &Take) -> bool {
        self.side == *side || (self.side.engine == side.engine && self.side.take == side.take
            && self.side.model_profile == side.model_profile
            && self.side.voice.is_some() && !take.voice.is_empty()
            && side.voice.as_deref() == Some(take.voice.as_str()))
    }

    pub(super) fn bind_render_engine(&mut self, engine: &str) {
        self.project_engine = engine.into();
    }

    pub(super) fn corrected_inputs(&mut self, library: Option<(String, String, String)>) -> Result<(), String> {
        if self.recording_revision.as_ref() != library.as_ref().map(|(_, _, revision)| revision) {
            return Err(t!("speech-fragment-edited"));
        }
        self.library = library.map(|(name, inputs, _)| ComparisonVoice {
            name, inputs, renamed: false, before_rename: None, trusted: true, checking_rename: false,
        });
        Ok(())
    }

    pub(super) fn pending_rename(&self, engine: &str) -> Option<(&str, &str, Option<&str>)> {
        if engine != self.side.engine {
            return None;
        }
        let voice = self.library.as_ref().filter(|voice| voice.trusted && voice.renamed)?;
        Some((&voice.name, &voice.inputs, voice.before_rename.as_deref()))
    }

    pub(super) fn reconciled(&mut self) {
        if let Some(voice) = &mut self.library {
            voice.renamed = false;
            voice.before_rename = None;
        }
    }
}

pub(super) fn voted_comparison<'a>(project: &SpeechProject, block: &'a Block) -> Option<&'a Comparison> {
    if block.ab.is_empty() {
        return None;
    }
    let take = active_take(block)?;
    let evidence = take.comparison.as_ref()?;
    // Selection is portable project configuration, not a claim about who
    // rendered the audio. A replacement recording never inherits the vote.
    if evidence.one_voice != project.settings.one_voice
        || evidence.original_ref != Comparison::reference_id(block)
        || (take.source == "ab" && !evidence.matches(take))
        || take.source == "own"
        || (evidence.one_voice && evidence.project_engine != project.settings.engine)
        || block.engine.as_ref() != Some(&evidence.side.engine)
    {
        return None;
    }
    let vote = block.ab.iter().rev().find(|vote| vote.sides.iter().any(|side| side.take == evidence.side.take))?;
    let picked = vote.sides.get(evidence.index)?;
    let rendered = block.takes.iter().find(|t| t.n == picked.take)?;
    // An implicit clone can consume the project's own WAV rather than any
    // library recording. Its reference identity was checked above; neither
    // a remapped default nor a remapped hidden voice identifies that WAV.
    let used_own = picked.voice.is_none() && block.own_ref.as_ref().is_some_and(|reference| {
        !reference.file.is_empty() && rendered.voice.strip_prefix("ref:") == Some(reference.file.as_str())
    });
    // In single-voice mode an implicit side never used the block's hidden
    // override. Package import may remap it independently of the actual voice.
    let block_voice_matches = match &picked.voice {
        Some(name) => block.voice.as_ref() == Some(name),
        None => evidence.one_voice || used_own || block.voice == evidence.block_voice
            || (evidence.block_voice.is_some() && !rendered.voice.is_empty()
                && block.voice.as_ref() == Some(&rendered.voice)),
    };
    if vote.picked != Some(evidence.index) || vote.sides.len() != 2 || !evidence.matches_side(picked, rendered)
        || !block_voice_matches
    {
        return None;
    }
    // A separately named side never consumed the project default. Portable
    // imports may rename that default without touching either side of the vote.
    let used_preset = evidence.project_voice.as_ref() == Some(&rendered.voice)
        && crate::engines::get(&picked.engine).is_some_and(|e| e.presets.iter().any(|p| p.id == rendered.voice))
        && !crate::engines::get(&evidence.project_engine).is_some_and(|e| e.presets.iter().any(|p| p.id == rendered.voice));
    let mut project_voice_matches = used_own || used_preset || !evidence.one_voice || evidence.project_voice == project.settings.voice
        || (evidence.side.voice.is_some() && evidence.side.voice != evidence.project_voice);
    for (index, side) in vote.sides.iter().enumerate() {
        let other = block.takes.iter().find(|t| t.n == side.take)?;
        let proof = other.comparison.as_ref()?;
        if !proof.matches(other) || proof.pair != evidence.pair || proof.index != index || !proof.matches_side(side, other) {
            return None;
        }
        if proof.side.voice.is_some() && proof.side.voice == evidence.project_voice && side.voice == project.settings.voice {
            project_voice_matches = true;
        } else if proof.side.voice.is_none() && !other.voice.is_empty()
            && proof.project_voice == evidence.project_voice && project.settings.voice.as_ref() == Some(&other.voice)
        {
            // A continuation has no library revision, but the package
            // remaps its recorded voice together with the project default.
            project_voice_matches = true;
        }
    }
    project_voice_matches.then_some(evidence)
}

pub(super) fn comparison_replaces_reference(project: &SpeechProject, block: &Block) -> bool {
    voted_comparison(project, block).is_some_and(|choice| {
        // Explicit library sides bypass continuation even for a matching speaker.
        // Old inherited continuations have no library recording revision.
        choice.side.voice.is_some() && (choice.one_voice || block.own_ref.is_some()
            || (project.settings.continuation && choice.recording_revision.is_some()))
    })
}

impl Block {
    /// Keep the selected recording's key format but not the winning vote's
    /// engine, voice or reference overrides in the render view.
    pub(super) fn for_render(mut self) -> Self {
        self.ab.clear();
        self
    }
}

// A vote is not a recording binding. An existing take must be checked in
// its own key format, even if another take once won under the same name.
fn recording_bindings<'a>(block: &'a Block, engine: &'a str, name: &'a str) -> impl Iterator<Item = (&'a str, bool)> {
    block.takes.iter().filter_map(move |take| {
        match block.active {
            Some(n) if take.n != n => return None,
            None if take.key_recording.is_none() => return None,
            _ => {}
        }
        if take.comparison.is_none() && take.key_recording.is_none() {
            return None;
        }
        let comparison = take.comparison.as_ref();
        let recorded_engine = comparison.map(|c| c.side.engine.as_str())
            .unwrap_or_else(|| take.engine.split(':').next().unwrap_or_default());
        if recorded_engine != engine {
            return None;
        }
        let recorded_name = if take.voice.is_empty() {
            comparison.and_then(|c| c.library.as_ref()).map(|v| v.name.as_str())
        } else {
            Some(take.voice.as_str())
        };
        if recorded_name != Some(name) {
            return None;
        }
        if let Some(digest) = take.key_recording.as_deref() {
            return Some((digest, true));
        }
        comparison?.recording_revision.as_deref().map(|digest| (digest, false))
    })
}

fn content_key_required<'a>(
    block: &Block, mut bindings: impl Iterator<Item = (&'a str, bool)>, revision: &str,
) -> bool {
    if block.active.is_none() {
        // Without a selection, only reproduce a content-bound key for
        // the exact recording it was issued for.
        return bindings.any(|(digest, bound)| bound && digest == revision);
    }
    bindings.any(|(digest, bound)| bound || digest != revision)
}

pub(super) fn retake_recording(project: &SpeechProject, block: &Block, revision: String) -> Option<String> {
    let name = project.voice_of(block)?;
    let bindings = recording_bindings(block, project.engine_of(block), &name);
    content_key_required(block, bindings, &revision).then_some(revision)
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) drama_ipa_mode: Option<super::drama_ipa::Mode>,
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
        Settings { drama_ipa_mode: None, lang: "auto".into(), engine: "higgs".into(), params: Params::default(), voice: None, pause_same_ms: 300, pause_switch_ms: 600, loudness: "video".into(), qc: QcSettings::default(), auto_stress: true, normalize: true, normalize_off: Vec::new(), timeline: false, max_stretch: 1.25, lead_into_silence: true, room_tone: false, breaths: false, continuation: false, tidy_pauses: true, level_pieces: true, autoplay: false, export_name: String::new(), clip_name: String::new(), cloud_model: String::new(), cloud_voice: String::new(), cloud_values: serde_json::Map::new(), lang_voices: BTreeMap::new(), one_voice: false }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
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
    #[serde(default, skip_serializing_if = "super::director_annotations::Director::is_empty")]
    pub director: super::director_annotations::Director,
    #[serde(
        default,
        deserialize_with = "performance_document::deserialize_performance",
        skip_serializing_if = "types::omit_performance"
    )]
    pub performance: Option<types::Performance>,
    /// Exact UTF-8 for original and selected readings, keyed by TextRevision.id@rev.
    #[serde(default, deserialize_with = "performance_document::deserialize_revisions", skip_serializing_if = "BTreeMap::is_empty")]
    pub reading_revisions: BTreeMap<String, String>,
    #[serde(default, skip_serializing, deserialize_with = "super::ipa_annotations::deserialize")]
    pub(crate) ipa_annotations: Option<super::ipa_annotations::Notes>,
    #[serde(skip)]
    pub(crate) pinyin_receipts: Vec<super::stress_audition::pinyin_receipt::Receipt>,
    /// Runtime context for subsequent validation, not part of the document.
    #[serde(skip)]
    pub(crate) attached_root: Option<std::path::PathBuf>,
    #[serde(skip)]
    pub(crate) queued_performance: Option<QueuedPerformance>,
    #[serde(skip)]
    pub(crate) editor_update: bool,
    // Editor reconciliation is infallible at the call site; the locked writer
    // checks the transition together with book validation before publication.
    #[serde(skip)]
    pub(crate) transition_error: Option<String>,
    #[serde(skip)]
    pub(crate) voice_rename: Option<(String, String)>,
    #[serde(skip)]
    pub(crate) suspended_languages: Vec<types::BlockBinding>,
    // Editor round trips carry only IDs, never the hidden recipes. The locked
    // document is the sole source of language data when a rule disappears.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) suspended_language_blocks: Vec<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct QueuedPerformance {
    pub(super) prior: [u8; 32],
    replayed: Option<[u8; 32]>,
    predecessors: std::collections::VecDeque<([u8; 32], std::sync::Arc<BookInputs>)>,
}

impl QueuedPerformance {
    fn new(prior: [u8; 32]) -> Self {
        Self { prior, replayed: None, predecessors: Default::default() }
    }

    pub(super) fn record(&mut self, previous: Option<Self>, inputs: BookInputs, after: [u8; 32]) {
        if let Some(previous) = previous {
            self.predecessors = previous.predecessors;
        }
        // Replay is a short autosave window, not a permanent undo log.
        self.predecessors.retain(|(id, _)| *id != after && *id != self.prior);
        // A long burst can keep submitting the very first editor snapshot.
        if let Some(index) = self.predecessors.iter().position(|(id, _)| Some(*id) == self.replayed) {
            let active = self.predecessors.remove(index).expect("matched replay");
            self.predecessors.push_front(active);
        }
        self.predecessors.push_front((self.prior, std::sync::Arc::new(inputs)));
        self.predecessors.truncate(4);
    }
}

impl PartialEq for SpeechProject {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind && self.version == other.version
            && self.name == other.name && self.created == other.created
            && self.settings == other.settings && self.cast == other.cast
            && self.cast_engines == other.cast_engines && self.cast_params == other.cast_params
            && self.characters == other.characters && self.cast_fx == other.cast_fx
            && self.chapters == other.chapters && self.dictionary == other.dictionary
            && self.book == other.book && self.key == other.key && self.tracks == other.tracks
            && self.director == other.director
            && self.performance == other.performance && self.reading_revisions == other.reading_revisions
            && self.ipa_annotations == other.ipa_annotations
    }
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
        SpeechProject { kind: KIND.into(), version: 1, name: String::new(), created: 0, settings: Settings::default(), cast: BTreeMap::new(), cast_engines: BTreeMap::new(), cast_params: BTreeMap::new(), characters: BTreeMap::new(), cast_fx: BTreeMap::new(), chapters: Vec::new(), dictionary: Vec::new(), book: None, key: String::new(), tracks: Vec::new(), director: Default::default(), performance: None, reading_revisions: BTreeMap::new(), ipa_annotations: None, pinyin_receipts: Vec::new(), attached_root: None, queued_performance: None, editor_update: false, transition_error: None, voice_rename: None, suspended_languages: Vec::new(), suspended_language_blocks: Vec::new() }
    }
}

/// Проект по таймкодам из реплик субтитров: реплика — блок; говорящий — из файла или рассказчик.
pub fn from_cues(name: &str, cues: &[crate::text::subimport::Cue], narrator: &str) -> SpeechProject {
    let tags = dialog_tags(cues.iter().map(|c| c.text.as_str()));
    let blocks = cues
        .iter()
        .map(|c| {
            let (speaker, text) = match c.speaker.as_deref() {
                Some(speaker) if !speaker.trim().is_empty() => (speaker, c.text.as_str()),
                _ => tags.get(c.text.trim()).copied().unwrap_or((narrator, c.text.as_str())),
            };
            Block {
                id: new_id(),
                speaker: speaker.to_string(),
                text: text.to_string(),
                start: Some(c.start),
                end: Some(c.end),
                ..Default::default()
            }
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
    pub(super) fn remove_private_performance(&mut self) {
        self.ipa_annotations = None;
        self.suspended_language_blocks.clear();
        self.suspended_languages.clear();
        self.performance = None;
        self.reading_revisions.clear();
    }

    pub(super) fn replace_text_chapters(&mut self, mut chapters: Vec<Chapter>) {
        let existing: std::collections::HashSet<_> = self.blocks().map(|b| b.id.as_str()).collect();
        for block in chapters.iter_mut().flat_map(|chapter| &mut chapter.blocks) {
            if !existing.contains(block.id.as_str()) {
                super::acting::clear_new_block(block);
            }
        }
        self.chapters = chapters;
        self.reconcile_rebuilt_chapters();
    }

    /// Only for an intentional rebuild: retained blocks keep their IDs and recordings.
    pub(super) fn reconcile_rebuilt_chapters(&mut self) {
        self.reconcile_chapters(true);
    }

    fn reconcile_chapters(&mut self, rebuilding: bool) {
        use std::collections::HashSet;
        let Some(mut doc) = self.performance.take() else { return };
        let blocks: HashMap<_, _> = self.chapters.iter().flat_map(|chapter| {
            chapter.blocks.iter().enumerate().map(move |(i, b)| (b.id.as_str(), (&chapter.id, i, b)))
        }).collect();
        if let Some(roles) = &mut doc.characters {
            let speakers: HashSet<_> = self.blocks().map(|b| &b.speaker).collect();
            roles.retain(|role| speakers.contains(&role.speaker)
                || self.characters.contains_key(&role.speaker) || self.cast.contains_key(&role.speaker));
        }
        let roles: HashMap<_, _> = doc.characters.iter().flatten().map(|r| (&r.id, &r.speaker)).collect();
        if let Some(scenes) = &mut doc.scenes {
            let chapters: HashMap<_, _> = self.chapters.iter().map(|c| (&c.id, &c.blocks)).collect();
            let mut occupied = HashSet::<&String>::new();
            scenes.retain(|scene| {
                let index = |id: &str| blocks.get(id).filter(|v| v.0 == &scene.chapter).map(|v| v.1);
                let (Some(first), Some(last)) = (index(&scene.first_block), index(&scene.last_block)) else {
                    return false;
                };
                let inside = |id: &String| index(id).is_some_and(|i| (first..=last).contains(&i));
                let speakers: HashSet<_> = scene.participants.iter().filter_map(|id| roles.get(id).copied()).collect();
                let Some(lines) = chapters.get(&scene.chapter).and_then(|lines| lines.get(first..=last)) else {
                    return false;
                };
                if lines.is_empty() || lines[0].hidden || lines[lines.len() - 1].hidden
                    || scene.participants.iter().chain(&scene.addressees).any(|id| !roles.contains_key(id))
                    || lines.iter().any(|line| occupied.contains(&line.id) || (!line.hidden && !speakers.contains(&line.speaker)))
                    || scene.changes.iter().any(|c| !inside(&c.block_id) || blocks[c.block_id.as_str()].2.hidden
                        || roles.get(&c.character_id).copied() != Some(&blocks[c.block_id.as_str()].2.speaker))
                    || scene.check_transitions(index).is_err()
                    || scene.transition_details.iter().flatten().any(|t| {
                        t.until_block.as_ref().is_some_and(|id| !inside(id) || blocks[id.as_str()].2.hidden)
                    })
                {
                    return false;
                }
                occupied.extend(lines.iter().map(|line| &line.id));
                true
            });
            if scenes.is_empty() { doc.scenes = None; }
        }
        let scenes: HashMap<_, _> = doc.scenes.iter().flatten().map(|s| {
            (&s.id, (&s.chapter, blocks[s.first_block.as_str()].1..=blocks[s.last_block.as_str()].1))
        }).collect();
        if let Some(bindings) = &mut doc.bindings {
            bindings.retain(|b| blocks.contains_key(b.block_id.as_str()));
            if bindings.is_empty() { doc.bindings = None; }
        }
        if let Some(plans) = &mut doc.plans {
            let profiles: HashMap<_, _> = doc.characters.iter().flatten().map(|r| (&r.id, r)).collect();
            let bindings: HashMap<_, _> = doc.bindings.iter().flatten().map(|b| (&b.block_id, b)).collect();
            let mut states = performance_document::SceneStates::new();
            if plans.iter().any(|p| p.snapshot.transition.mode == types::LinkMode::Live) {
                let chapters: HashMap<_, _> = self.chapters.iter().map(|c| (&c.id, &c.blocks)).collect();
                for scene in doc.scenes.iter().flatten() {
                    let first = blocks[scene.first_block.as_str()].1;
                    let last = blocks[scene.last_block.as_str()].1;
                    let lines = &chapters[&scene.chapter][first..=last];
                    let changes = scene.changes.iter().map(|c| (&c.block_id, c)).collect();
                    performance_document::collect_scene_states(&mut states, scene, lines, &profiles, &changes);
                }
            }
            let history: HashMap<_, _> = doc.takes.iter().flatten()
                .map(|t| ((&t.block_id, t.take), &t.plan_id)).collect();
            let retained: HashSet<_> = history.values().copied().collect();
            let continuations = std::cell::OnceCell::new();
            let limit = self.continuation_limit();
            let mut dependants: HashMap<_, Vec<usize>> = HashMap::new();
            let mut dropped = HashSet::new();
            let mut pending = Vec::new();
            for (i, plan) in plans.iter().enumerate() {
                let snap = &plan.snapshot;
                let historical = retained.contains(&plan.id);
                // An ordinary edit may invalidate a current recipe, not a recording.
                // Keep its foreign keys so validation rejects an unrepresentable edit.
                if historical && !rebuilding {
                    continue;
                }
                let bypasses_continuation = !historical && plan.voice_kind == types::VoiceKind::Clone
                    && snap.transition.source == types::Source::Library
                    && blocks.get(snap.block_id.as_str()).is_some_and(|(_, _, b)| {
                        self.effective_predecessor(b, plan, &continuations, limit).is_some()
                    });
                let keep = !bypasses_continuation && blocks.contains_key(snap.block_id.as_str()) && snap.transition.previous.as_ref().is_none_or(|prev| {
                    let Some(&previous) = blocks.get(prev.block.as_str()) else { return false };
                    roles.get(&prev.character_id).is_some_and(|speaker| historical || *speaker == &previous.2.speaker)
                        && prev.scene_id.as_ref().is_none_or(|id| scenes.get(id).is_some_and(|(chapter, range)| {
                            historical || (*chapter == previous.0 && range.contains(&previous.1))
                        }))
                        && previous.2.takes.iter().any(|t| t.n == prev.take)
                        && (historical || snap.transition.mode != types::LinkMode::Live
                            || performance_document::compatible_live_scene(
                                snap, prev, profiles[&prev.character_id], &states, &bindings,
                                previous.2, &self.settings.lang,
                            ))
                        && (historical || self.current_predecessor(
                            plan, blocks[snap.block_id.as_str()], previous, &continuations, limit,
                        ).is_ok())
                });
                if !keep {
                    pending.push(i);
                } else if snap.transition.mode == types::LinkMode::Live {
                    if let Some(id) = snap.transition.previous.as_ref().and_then(|p| history.get(&(&p.block, p.take))) {
                        dependants.entry(*id).or_default().push(i);
                    }
                }
            }
            // Removing one recorded plan can also invalidate a chain of live dependants.
            while let Some(i) = pending.pop() {
                let id = &plans[i].id;
                if dropped.insert(id.clone()) {
                    if let Some(children) = dependants.remove(id) {
                        pending.extend(children);
                    }
                }
            }
            plans.retain(|p| !dropped.contains(&p.id));
            if plans.is_empty() { doc.plans = None; }
        }
        if let Some(takes) = &mut doc.takes {
            let ids: HashSet<_> = doc.plans.iter().flatten().map(|p| &p.id).collect();
            takes.retain(|t| ids.contains(&t.plan_id));
            if takes.is_empty() { doc.takes = None; }
        }
        let key = |r: &types::TextRevision| format!("{}@{}", r.id, r.rev);
        let mut used: HashSet<_> = doc.bindings.iter().flatten().filter_map(|b| b.reading.as_ref())
            .chain(doc.plans.iter().flatten().map(|p| &p.snapshot.reading))
            .flat_map(|reading| [key(&reading.original), key(&reading.selected)]).collect();
        if let Some(samples) = &mut doc.samples {
            samples.retain(|sample| match &sample.reading {
                None => sample.purpose == types::Purpose::Style,
                Some(r) => {
                    let revision = key(r);
                    if used.contains(&revision) {
                        return true;
                    }
                    if blocks.get(r.id.as_str()).is_some_and(|(_, _, b)| {
                        self.reading_revisions.get(&revision) == Some(&b.text) && types::digest(&b.text) == r.digest
                    }) {
                        used.insert(revision);
                        true
                    } else {
                        false
                    }
                }
            });
        }
        self.reading_revisions.retain(|id, _| used.contains(id));
        self.performance = (!doc.is_empty()).then_some(doc);
    }

    pub fn blocks(&self) -> impl Iterator<Item = &Block> {
        self.chapters.iter().flat_map(|c| c.blocks.iter())
    }

    pub fn block_mut(&mut self, id: &str) -> Option<&mut Block> {
        self.chapters.iter_mut().flat_map(|c| c.blocks.iter_mut()).find(|b| b.id == id)
    }

    /// Names the library voice `from` as `to` wherever the project speaks with it or made a take with it; whether it
    /// did anywhere.
    pub fn rename_voice(&mut self, from: &str, to: &str) -> bool {
        let mut changed = false;
        let library = |engine: &str| {
            let id = engine.split(':').next().unwrap_or_default();
            !crate::engines::is_cloud(id)
                && !crate::engines::get(id).is_some_and(|e| e.presets.iter().any(|p| p.id == from))
        };
        // A shared default may be a preset for one engine and a library
        // name for another. Split only the consumers that must diverge.
        let mut overrides = BTreeMap::new();
        let mut inherited = std::collections::HashSet::new();
        for b in self.blocks().filter(|b| b.voice.as_deref().is_none_or(str::is_empty)) {
            let Some((name, declared)) = self.inherited_voice(b) else { continue };
            if name == from {
                // The local override survives a switch back out of one-voice mode.
                let consumes = library(self.block_engine(b));
                if !b.takes.is_empty() {
                    inherited.insert(b.id.clone());
                }
                if consumes != library(declared) {
                    overrides.insert(b.id.clone(), if consumes { to } else { from });
                }
            }
        }
        changed |= !overrides.is_empty();
        let mut swap = |engine: &str, v: &mut String| {
            if v == from && library(engine) {
                *v = to.to_string();
                changed = true;
            }
        };
        let default = self.settings.engine.as_str();
        let speaker_engine = |speaker: &str| self.cast_engines.get(speaker).map(String::as_str)
            .filter(|engine| !engine.is_empty()).unwrap_or(default);
        if let Some(v) = self.settings.voice.as_mut() {
            swap(default, v);
        }
        for v in self.settings.lang_voices.values_mut() {
            swap(default, v);
        }
        for (speaker, v) in &mut self.cast {
            swap(speaker_engine(speaker), v);
        }
        for b in self.chapters.iter_mut().flat_map(|c| c.blocks.iter_mut()) {
            let engine = b.engine.as_deref().filter(|e| !e.is_empty()).unwrap_or_else(|| speaker_engine(&b.speaker));
            let shared_name = inherited.contains(&b.id) || b.voice.as_deref() == Some(from);
            let materialized = overrides.remove(&b.id);
            if let Some(name) = materialized {
                b.voice = Some(name.into());
            } else if let Some(v) = b.voice.as_mut() {
                swap(engine, v);
            }
            for side in b.ab.iter_mut().flat_map(|vote| &mut vote.sides) {
                if let Some(voice) = &mut side.voice {
                    swap(if side.engine.is_empty() { engine } else { &side.engine }, voice);
                }
            }
            let has_bound = b.takes.iter().any(|take| take.voice == from && take.key_recording.is_some());
            let mixed_keys = has_bound && b.takes.iter().any(|take| take.voice == from && take.key_recording.is_none());
            for take in &mut b.takes {
                let rendered_engine = take.comparison.as_ref().map(|choice| choice.side.engine.as_str())
                    .unwrap_or(if take.engine.is_empty() { engine } else { &take.engine });
                let followed_name = take.voice == from;
                swap(rendered_engine, &mut take.voice);
                if mixed_keys && followed_name && take.voice != from && take.comparison.is_none()
                    && matches!(take.source.as_str(), "synth" | "multitake" | "retry")
                    && take.recording_rename.as_ref().is_none_or(|previous| previous.key != take.key)
                {
                    take.recording_rename = Some(RecordingRename {
                        from: from.into(), key: take.key.clone(), trusted: true,
                    });
                }
                if let Some(choice) = &mut take.comparison {
                    // Before voting the editor and an implicit side can still
                    // inherit the same name from different engine namespaces.
                    let split = shared_name && !choice.one_voice && choice.side.voice.is_none()
                        && (choice.renamed_inheritance.as_deref() == Some(from)
                            || (followed_name && library(engine) != library(&choice.side.engine)));
                    if let Some(voice) = choice.library.as_mut().filter(|voice| voice.name == from) {
                        // The bulk migration may also encounter a currently
                        // inactive side sharing the ordinary block's old key.
                        voice.before_rename.get_or_insert_with(|| take.key.clone());
                        swap(&choice.side.engine, &mut voice.name);
                        voice.renamed = true;
                        voice.checking_rename = voice.trusted;
                    }
                    for voice in [&mut choice.side.voice, &mut choice.block_voice].into_iter().flatten() {
                        swap(&choice.side.engine, voice);
                    }
                    if split {
                        let editor_name = if library(engine) { to } else { from };
                        choice.renamed_inheritance = Some(editor_name.to_owned());
                        choice.block_voice.clone_from(&b.voice);
                    } else if materialized.is_some() && choice.side.voice.is_none() && choice.side.engine == engine
                        && choice.block_voice.as_deref().is_none_or(str::is_empty)
                    {
                        choice.block_voice.clone_from(&b.voice);
                    }
                    if let Some(voice) = &mut choice.project_voice {
                        swap(&choice.project_engine, voice);
                    }
                }
            }
        }
        if changed {
            self.voice_rename = Some((from.to_owned(), to.to_owned()));
        }
        changed
    }

    /// Engine for the selected recording, including a validated comparison.
    pub fn engine_of<'a>(&'a self, b: &'a Block) -> &'a str {
        if let Some(choice) = voted_comparison(self, b) {
            return &choice.side.engine;
        }
        self.editor_engine(b)
    }

    /// Движок, что озвучивает блок: свой блока, персонажа, проекта; в режиме одного голоса — проекта.
    pub(super) fn editor_engine<'a>(&'a self, b: &'a Block) -> &'a str {
        if self.settings.one_voice {
            return &self.settings.engine;
        }
        self.block_engine(b)
    }

    fn block_engine<'a>(&'a self, b: &'a Block) -> &'a str {
        b.engine.as_deref().filter(|e| !e.is_empty()).or_else(|| self.cast_engines.get(&b.speaker).map(String::as_str).filter(|e| !e.is_empty())).unwrap_or(&self.settings.engine)
    }

    /// Voice for the selected recording, including a validated comparison.
    pub fn voice_of(&self, b: &Block) -> Option<String> {
        if let Some(choice) = voted_comparison(self, b) {
            if choice.side.voice.is_some() {
                return b.voice.clone();
            }
            // The default's engine and the implicit side can interpret the
            // same name differently. Only the library use follows a rename.
            let renamed = choice.renamed_inheritance.is_some() && choice.renamed_inheritance == self.editor_voice(b);
            let shared_default = choice.one_voice && choice.side.engine != choice.project_engine
                && choice.project_voice.as_deref().is_some_and(|v| !v.is_empty());
            if renamed || shared_default {
                if let Some(rendered) = b.takes.iter().find(|t| t.n == choice.side.take && !t.voice.is_empty()) {
                    if choice.recording_revision.is_some()
                        || crate::engines::get(&choice.side.engine).is_some_and(|e| e.presets.iter().any(|p| p.id == rendered.voice))
                    {
                        return Some(rendered.voice.clone());
                    }
                }
            }
        }
        self.editor_voice(b)
    }

    /// Голос блока: свой, иначе по языку блока, иначе спикера по составу, иначе голос проекта; `None` — базовый голос
    /// движка. В режиме одного голоса — голос проекта.
    pub(super) fn editor_voice(&self, b: &Block) -> Option<String> {
        if self.settings.one_voice {
            return self.settings.voice.clone().filter(|v| !v.is_empty());
        }
        b.voice
            .clone()
            .filter(|v| !v.is_empty())
            .or_else(|| self.inherited_voice(b).map(|(name, _)| name.to_owned()))
    }

    fn inherited_voice(&self, b: &Block) -> Option<(&str, &str)> {
        let default = self.settings.engine.as_str();
        if !b.lang.is_empty() && b.lang != self.settings.lang {
            if let Some(name) = self.settings.lang_voices.get(&b.lang).filter(|name| !name.is_empty()) {
                return Some((name, default));
            }
        }
        if let Some(name) = self.cast.get(&b.speaker).filter(|name| !name.is_empty()) {
            let engine = self.cast_engines.get(&b.speaker).map(String::as_str).filter(|id| !id.is_empty()).unwrap_or(default);
            return Some((name, engine));
        }
        self.settings.voice.as_deref().filter(|name| !name.is_empty()).map(|name| (name, default))
    }

    /// The sampling the block is voiced with: its own, else its speaker's, else the project's; with one voice the
    /// project's.
    pub fn params_of(&self, b: &Block) -> Params {
        let mut params = if self.settings.one_voice {
            self.settings.params.clone()
        } else if let Some(own) = b.params.as_ref().filter(|p| !p.inherit_sampling) {
            let mut params = own.clone();
            if let Some(base) = b.seed_override {
                params.seed = base.unwrap_or(self.settings.params.seed);
            }
            params
        } else {
            self.cast_params.get(&b.speaker).filter(|p| !p.inherit_sampling)
                .unwrap_or(&self.settings.params).clone()
        };
        params.voxcpm_adapter = self.adapter_choice(b).cloned().unwrap_or_default();
        params
    }

    pub(super) fn voxcpm_adapter<'a>(&'a self, b: &'a Block) -> Option<&'a str> {
        self.adapter_choice(b)?.id()
    }

    fn adapter_choice<'a>(&'a self, b: &'a Block) -> Option<&'a crate::voices::voxcpm_apply::Choice> {
        if self.engine_of(b) != speech_engines::voxcpm::ENGINE {
            return None;
        }
        if !self.settings.one_voice {
            for params in [b.params.as_ref(), self.cast_params.get(&b.speaker)].into_iter().flatten() {
                if !params.voxcpm_adapter.inherits() {
                    return Some(&params.voxcpm_adapter);
                }
            }
        }
        Some(&self.settings.params.voxcpm_adapter)
    }

    fn check_seed_override(b: &Block, engine: &str) -> Result<(), String> {
        if let Some(seed) = b.seed_override.flatten() {
            if seed >= crate::engines::tts_host::SEED_RANGE {
                return Err(format!("block {}: invalid seed_override {seed}", b.id));
            }
            if !crate::engines::get(engine).is_some_and(|m| m.deterministic_seed) {
                return Err(format!("block {}: {engine} does not support seed_override", b.id));
            }
        }
        Ok(())
    }

    pub(super) fn checked_params(&self, b: &Block) -> Result<Params, String> {
        let engine = self.engine_of(b);
        if b.params.is_some() && !self.settings.one_voice {
            Self::check_seed_override(b, engine)?;
        }
        let params = self.params_of(b);
        params.checked_for(Some(engine))?;
        Ok(params)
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
        self.validate_book(rules)?;
        self.validate_performance()
    }

    pub(super) fn validate_book(&self, rules: &ValidationRules) -> Result<(), String> {
        if let Some(error) = &self.transition_error {
            return Err(error.clone());
        }
        if self.kind != KIND {
            return Err(format!("this is a {} project, not a speech one", self.kind));
        }
        self.settings.params.checked_for(Some(&self.settings.engine))?;
        self.director.validate()?;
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
            let engine = self.cast_engines.get(speaker).filter(|s| !s.is_empty()).unwrap_or(&self.settings.engine);
            params.checked_for(Some(engine)).map_err(|e| format!("speaker {speaker}: {e}"))?;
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
                if b.own_ref.as_ref().is_some_and(|r| !r.file.is_empty() && !recording_file(&r.file)) {
                    return Err(format!("block {}: reference must be a file in refs/", b.id));
                }
                let mut numbers = std::collections::HashSet::new();
                for take in &b.takes {
                    if !numbers.insert(take.n) {
                        return Err(format!("block {} repeats take {}", b.id, take.n));
                    }
                }
                if (b.approved_take_inferred && b.approved_take.is_none())
                    || (b.approved_take.is_some() && b.review != "approved")
                {
                    return Err(format!("block {}: inconsistent take approval", b.id));
                }
                for n in [b.active, b.pinned, b.approved_take].into_iter().flatten() {
                    if !numbers.contains(&n) {
                        return Err(format!("block {} points at take {n}, which it does not have", b.id));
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
                    let engine = self.block_engine(b);
                    params.checked_for(Some(engine)).map_err(|e| format!("block {}: {e}", b.id))?;
                    Self::check_seed_override(b, engine)?;
                }
                if let Some(profile) = &self.params_of(b).model_profile {
                    profile.checked(Some(self.engine_of(b)))?;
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

static DIALOG: LazyLock<Regex> = LazyLock::new(|| Regex::new(
    r"(?s)^(?:\[\s*(\p{L}[\p{L}\p{M}\p{N} ._'’-]{0,39}?)\s*\]\s+|(\p{L}[\p{L}\p{M}\p{N} ._'’-]{0,30}?)\s*(?::\s+|：\s*))(\S.*)$"
).expect("dialog"));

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

fn bracket_close(c: char) -> Option<char> {
    match c {
        '(' => Some(')'),
        '（' => Some('）'),
        '[' => Some(']'),
        '【' => Some('】'),
        _ => None,
    }
}

/// CJK sentence terminals are boundaries without whitespace; marks inside parentheses stay with the remark.
fn split_cjk_sentences(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut stack = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if let Some(close) = bracket_close(c) {
            stack.push(close);
        } else if stack.last() == Some(&c) {
            stack.pop();
        }
        if stack.is_empty() && matches!(c, '。' | '！' | '？') {
            let mut end = at + c.len_utf8();
            while let Some(&(next_at, next)) = chars.peek() {
                if matches!(next, '」' | '』' | '”' | '’' | '》') {
                    end = next_at + next.len_utf8();
                    chars.next();
                } else {
                    break;
                }
            }
            out.push(&text[start..end]);
            start = end;
        }
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

fn atomic_words(sentence: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = None;
    let mut stack = Vec::new();
    for (byte, c) in sentence.char_indices() {
        if stack.is_empty() && c.is_whitespace() {
            if let Some(start) = start.take() {
                out.push(&sentence[start..byte]);
            }
            continue;
        }
        if start.is_none() {
            start = Some(byte);
        }
        if let Some(close) = bracket_close(c) {
            stack.push(close);
        } else if c == '<'
            && sentence[byte + c.len_utf8()..].contains('>')
            && sentence[byte + c.len_utf8()..].chars().next().is_some_and(|next| next.is_alphabetic() || matches!(next, '/' | '|' | '!' | '['))
        {
            stack.push('>');
        } else if stack.last() == Some(&c) {
            stack.pop();
        }
    }
    if let Some(start) = start {
        out.push(&sentence[start..]);
    }
    out
}

fn punctuation_char(c: char) -> bool {
    c.is_ascii_punctuation()
        || matches!(
            c,
            '—' | '–' | '―' | '…' | '«' | '»' | '“' | '”' | '‘' | '’' | '„' | '〈' | '〉' | '《' | '》'
                | '，' | '。' | '、' | '；' | '：' | '！' | '？' | '「' | '」' | '『' | '』'
        )
}

fn punctuation_token(token: &str) -> bool {
    let mut chars = token.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    !matches!(first, '(' | '（' | '[' | '【' | '<') && punctuation_char(first) && chars.all(punctuation_char)
}

fn word_units(sentence: &str) -> Vec<String> {
    let mut raw_units = Vec::new();
    let mut pending = String::new();
    for token in atomic_words(sentence) {
        if punctuation_token(token) {
            if !pending.is_empty() {
                pending.push(' ');
            }
            pending.push_str(token);
            continue;
        }
        if pending.is_empty() {
            raw_units.push(token.to_string());
        } else {
            pending.push(' ');
            pending.push_str(token);
            raw_units.push(std::mem::take(&mut pending));
        }
    }
    if !pending.is_empty() {
        if let Some(last) = raw_units.last_mut() {
            last.push(' ');
            last.push_str(&pending);
        } else {
            raw_units.push(pending);
        }
    }
    let mut units: Vec<String> = Vec::new();
    let mut held = String::new();
    for unit in raw_units {
        if !crate::speech::text::visible(&unit).chars().any(char::is_alphanumeric) {
            if let Some(last) = units.last_mut() {
                last.push(' ');
                last.push_str(&unit);
            } else {
                if !held.is_empty() {
                    held.push(' ');
                }
                held.push_str(&unit);
            }
            continue;
        }
        if held.is_empty() {
            units.push(unit);
        } else {
            held.push(' ');
            held.push_str(&unit);
            units.push(std::mem::take(&mut held));
        }
    }
    if !held.is_empty() {
        if let Some(last) = units.last_mut() {
            last.push(' ');
            last.push_str(&held);
        } else {
            units.push(held);
        }
    }
    units
}

fn chunk_checked(text: &str, limit: usize, check: &dyn Fn() -> Result<(), String>) -> Result<Vec<String>, String> {
    check()?;
    let text = text.trim();
    if text.chars().count() <= limit {
        return Ok(vec![text.to_string()]);
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut cur_len = 0usize;
    for raw in crate::speech::text::sentences(text) {
        check()?;
        for sentence in split_cjk_sentences(raw) {
            check()?;
            let space = sentence.chars().next().is_some_and(char::is_whitespace);
            let sentence = sentence.trim();
            if sentence.is_empty() {
                continue;
            }
            let len = sentence.chars().count();
            if len > limit {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    cur_len = 0;
                }
                for unit in word_units(sentence) {
                    check()?;
                    let unit_len = unit.chars().count();
                    if !cur.is_empty() && cur_len.saturating_add(1).saturating_add(unit_len) > limit {
                        out.push(std::mem::take(&mut cur));
                        cur_len = 0;
                    }
                    if !cur.is_empty() {
                        cur.push(' ');
                        cur_len = cur_len.saturating_add(1);
                    }
                    cur.push_str(&unit);
                    cur_len = cur_len.saturating_add(unit_len);
                }
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    cur_len = 0;
                }
                continue;
            }
            let gap = usize::from(!cur.is_empty() && space);
            if !cur.is_empty() && cur_len.saturating_add(gap).saturating_add(len) > limit {
                out.push(std::mem::take(&mut cur));
                cur_len = 0;
            }
            if !cur.is_empty() && space {
                cur.push(' ');
                cur_len = cur_len.saturating_add(1);
            }
            cur.push_str(sentence);
            cur_len = cur_len.saturating_add(len);
        }
    }
    check()?;
    if !cur.is_empty() {
        out.push(cur);
    }
    let mut parts = Vec::new();
    let mut pending = String::new();
    for part in out {
        if crate::speech::text::visible(&part).chars().any(char::is_alphanumeric) {
            if pending.is_empty() {
                parts.push(part);
            } else {
                pending.push(' ');
                pending.push_str(&part);
                parts.push(std::mem::take(&mut pending));
            }
        } else if let Some(last) = parts.last_mut() {
            last.push(' ');
            last.push_str(&part);
        } else {
            if !pending.is_empty() {
                pending.push(' ');
            }
            pending.push_str(&part);
        }
    }
    if !pending.is_empty() {
        if let Some(last) = parts.last_mut() {
            last.push(' ');
            last.push_str(&pending);
        } else {
            parts.push(pending);
        }
    }
    Ok(parts)
}

/// Текст → блоки (спикер, текст). В диалоге строка без имени сразу под репликой — её продолжение,
/// а после пустой строки — абзац рассказчика.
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

fn script_text(text: &str) -> String {
    let text = lf(text);
    let text = normalize_pasted_text(&text);
    let mut normalized = String::with_capacity(text.len());
    for line in text.lines() {
        match line.trim() {
            "" => {}
            // A scene break stands alone even when the script has no blank lines around it.
            "* * *" => normalized.push_str("\n* * *\n"),
            _ => normalized.push_str(line),
        }
        normalized.push('\n');
    }
    normalized
}

/// `split_text`, and with `lines` the direct speech of each narrator paragraph (`direct_speech`) goes to that speaker,
/// the author's words staying the narrator's.
pub fn split_text_lines(text: &str, narrator: &str, lines: Option<&str>) -> Vec<(String, String)> {
    split_text_lines_checked(text, narrator, lines, BLOCK_CHARS, &|| Ok(())).expect("the default splitter cannot be cancelled")
}

fn split_text_lines_checked(
    text: &str,
    narrator: &str,
    lines: Option<&str>,
    limit: usize,
    check: &dyn Fn() -> Result<(), String>,
) -> Result<Vec<(String, String)>, String> {
    check()?;
    let text = script_text(text);
    let tags = dialog_tags(text.lines());
    split_tagged_checked(&text, narrator, "paragraphs", lines, &tags, limit, check)
}

type DialogTags<'a> = HashMap<&'a str, (&'a str, &'a str)>;

fn dialog_tags<'a>(lines: impl Iterator<Item = &'a str>) -> DialogTags<'a> {
    use crate::text::adapter::{DRAMA_TAGS, HIGGS_TAGS, SUPERTONIC_TAGS};

    let mut tags = HashMap::new();
    let mut counts = HashMap::new();
    let mut total = 0;
    let mut tagged = 0;
    for line in lines.map(str::trim).filter(|l| !l.is_empty() && *l != "* * *") {
        total += 1;
        let Some(captures) = DIALOG.captures(line) else { continue };
        let speaker = captures.get(1).or_else(|| captures.get(2)).unwrap().as_str();
        let lower = speaker.to_lowercase();
        if matches!(lower.as_str(), "внимание" | "http" | "https" | "ftp" | "www" | "url") {
            continue;
        }
        if captures.get(1).is_some() {
            let control = lower.split_whitespace().next().unwrap();
            if matches!(control, "pause" | "rate" | "speed" | "tempo" | "sfx" | "sound" | "music" | "пауза" | "музыка" | "шум" | "смех" | "вздох")
                || DRAMA_TAGS.iter().chain(&HIGGS_TAGS).chain(&SUPERTONIC_TAGS).any(|(_, values)| values.contains(&lower.as_str()))
                || speaker.split_whitespace().any(|word| word.starts_with(char::is_lowercase))
            {
                continue;
            }
        }
        tagged += 1;
        *counts.entry(speaker).or_insert(0) += 1;
        tags.insert(line, (speaker, captures.get(3).unwrap().as_str()));
    }
    // Count occurrences, not distinct lines: two identical turns are still evidence for a speaker.
    if tagged < 2 || tagged * 2 < total {
        tags.retain(|line, (speaker, _)| {
            line.starts_with('[') || line[speaker.len()..].trim_start().starts_with('：') || counts[*speaker] >= 2
        });
    }
    tags
}

fn split_tagged_checked(
    text: &str,
    narrator: &str,
    split: &str,
    lines: Option<&str>,
    tags: &DialogTags,
    limit: usize,
    check: &dyn Fn() -> Result<(), String>,
) -> Result<Vec<(String, String)>, String> {
    check()?;
    let mut raw: Vec<(String, String)> = Vec::new();
    for paragraph in text.split("\n\n") {
        check()?;
        let paragraph = paragraph.trim();
        if paragraph.is_empty() {
            continue;
        }
        if split == "lines" || paragraph.lines().any(|line| tags.contains_key(line.trim())) {
            let start = raw.len();
            for line in paragraph.lines().map(str::trim) {
                check()?;
                let (speaker, said) = match tags.get(line).copied() {
                    Some(turn) => turn,
                    None if split != "lines" && raw.len() > start => {
                        let last = raw.last_mut().unwrap();
                        last.1.push(' ');
                        last.1.push_str(line);
                        continue;
                    }
                    None => (narrator, line),
                };
                raw.push((speaker.to_string(), said.to_string()));
            }
            continue;
        }
        let joined = paragraph.split_whitespace().collect::<Vec<_>>().join(" ");
        if split == "blank" || joined == "* * *" {
            raw.push((narrator.to_string(), joined));
        } else if let Some(who) = lines {
            for (speech, text) in crate::text::direct_speech::split(&joined) {
                check()?;
                let speaker = if speech { who } else { narrator };
                if !text.is_empty() {
                    raw.push((speaker.to_string(), text));
                }
            }
        } else {
            raw.push((narrator.to_string(), joined));
        }
    }
    if matches!(split, "blank" | "lines") {
        return Ok(raw);
    }
    let mut out = Vec::new();
    for (speaker, said) in raw {
        check()?;
        out.extend(chunk_checked(&said, limit, check)?.into_iter().map(|text| (speaker.clone(), text)));
    }
    check()?;
    Ok(out)
}

/// Новый проект из текста: одна глава, блоки по `blocks_of`.
pub fn from_text(name: &str, text: &str, narrator: &str) -> SpeechProject {
    from_text_with_limit(name, text, narrator, BLOCK_CHARS)
}

/// `from_text` with the paragraph target chosen by the import (`BLOCK_CHARS` when absent).
pub fn from_text_with_limit(name: &str, text: &str, narrator: &str, limit: usize) -> SpeechProject {
    from_script_with_limit(name, text, narrator, "paragraphs", limit)
}

/// The chapters a text is split into for a project whose text is replaced whole: one chapter, cut by the asked split
/// (`paragraphs`, `blank`, `lines` or `markers`); an empty text leaves no chapter at all.
pub fn chapters_from_text(text: &str, split: &str, narrator: &str) -> Vec<Chapter> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    let project = match split {
        "markers" => from_marked_text("", text, narrator),
        "lines" => from_lines("", text, narrator),
        "blank" => from_blank_lines("", text, narrator),
        _ => from_text("", text, narrator),
    };
    project.chapters
}

/// Пакет: каждый абзац между пустыми строками — один блок целиком, без нарезки длинного абзаца по предложениям.
/// Абзац, чьи строки несут метки спикеров (как в `split_text_lines`), отдаёт каждую реплику её персонажу — абзац
/// рассказчика между репликами остаётся целым блоком.
pub fn from_blank_lines(name: &str, text: &str, narrator: &str) -> SpeechProject {
    from_script(name, text, narrator, "blank")
}

/// Пакет: каждая непустая строка — отдельный клип (блок), без нарезки; в диалоге строка `Имя: …` — реплика этого
/// спикера, как в разборе по абзацам.
pub fn from_lines(name: &str, text: &str, narrator: &str) -> SpeechProject {
    from_script(name, text, narrator, "lines")
}

fn from_script(name: &str, text: &str, narrator: &str, split: &str) -> SpeechProject {
    from_script_with_limit(name, text, narrator, split, BLOCK_CHARS)
}

fn from_script_with_limit(name: &str, text: &str, narrator: &str, split: &str, limit: usize) -> SpeechProject {
    let text = script_text(text);
    let tags = dialog_tags(text.lines());
    let blocks = blocks_by_split(text.as_ref(), split, narrator, &tags, limit);
    SpeechProject { name: name.to_string(), created: now(), chapters: vec![Chapter { id: new_id(), title: String::new(), blocks }], ..Default::default() }
}

/// The blocks of a text cut by the asked split mode: `paragraphs` (long ones at sentences), `blank` (a paragraph per
/// blank-line part) or `lines` (one per non-empty line).
fn blocks_by_split(text: &str, split: &str, narrator: &str, tags: &DialogTags, limit: usize) -> Vec<Block> {
    let parts = split_tagged_checked(text, narrator, split, None, tags, limit, &|| Ok(())).expect("the default splitter cannot be cancelled");
    blocks_from_parts(parts, split)
}

/// A project from a text whose chapters are marked: a line starting with `#` opens a chapter named by the rest of the
/// line, a line of `---` opens an unnamed one; the text between markers is cut into blocks as a plain text is. A text
/// with no marker is one chapter, as `from_text` makes it; markers with no text under them open no chapter.
pub fn from_marked_text(name: &str, text: &str, narrator: &str) -> SpeechProject {
    let text = script_text(text);
    let tags = dialog_tags(text.lines().map(str::trim).filter(|line| !line.starts_with('#') && *line != "---"));
    let mut chapters: Vec<Chapter> = Vec::new();
    let mut title = String::new();
    let mut body = String::new();
    let mut close = |title: &mut String, body: &mut String| {
        if body.trim().is_empty() {
            return;
        }
        let blocks = blocks_by_split(body, "paragraphs", narrator, &tags, BLOCK_CHARS);
        if !blocks.is_empty() {
            chapters.push(Chapter { id: new_id(), title: std::mem::take(title), blocks });
        }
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
    from_files_split_with_limit(name, files, narrator, split, BLOCK_CHARS)
}

/// `from_files_split` with the paragraph target chosen by the import (`BLOCK_CHARS` when absent).
pub fn from_files_split_with_limit(name: &str, files: &[(String, String)], narrator: &str, split: &str, limit: usize) -> SpeechProject {
    let scripts: Vec<_> = files
        .iter()
        .filter(|(_, text)| !text.trim().is_empty())
        .map(|(file, text)| (file, script_text(text)))
        .collect();
    let tags = dialog_tags(scripts.iter().flat_map(|(_, text)| text.lines()));
    let chapters = scripts
        .iter()
        .map(|(file, text)| {
            let title = std::path::Path::new(file).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| (*file).clone());
            Chapter { id: new_id(), title, blocks: blocks_by_split(text, split, narrator, &tags, limit) }
        })
        .collect();
    SpeechProject { name: name.to_string(), created: now(), chapters, ..Default::default() }
}

/// Блок, чей дубль служит рефом продолжения: ближайший видимый выше с тем же голосом и выбранным дублем.
pub fn continuation_source<'a>(project: &'a SpeechProject, b: &Block) -> Option<(&'a Block, &'a Take)> {
    continuation_for(project, b, SpeechProject::voice_of)
}

fn continuation_for<'a>(
    project: &'a SpeechProject, b: &Block, voice_of: fn(&SpeechProject, &Block) -> Option<String>,
) -> Option<(&'a Block, &'a Take)> {
    if !project.settings.continuation {
        return None;
    }
    let voice = voice_of(project, b);
    let blocks: Vec<&Block> = project.blocks().collect();
    let at = blocks.iter().position(|x| x.id == b.id)?;
    blocks[..at]
        .iter()
        .rev()
        .filter(|x| !x.hidden && !says_nothing(&x.text))
        .find(|x| voice_of(project, x) == voice)
        .and_then(|x| continuation_take(x).map(|t| (*x, t)))
}

fn continuation_take(block: &Block) -> Option<&Take> {
    // Only acceptance clears the trial marker; active alone is not evidence of acceptance.
    active_take(block).filter(|take| take.alignment_trial.is_none() && take.source != "private")
}

pub(super) fn continuation_index(project: &SpeechProject) -> HashMap<&str, (&Block, &Take)> {
    let mut sources = HashMap::new();
    if !project.settings.continuation {
        return sources;
    }
    let mut last = HashMap::new();
    for block in project.blocks() {
        #[cfg(test)]
        tests::CONTINUATION_VISITS.set(tests::CONTINUATION_VISITS.get() + 1);
        let previous = last.entry(project.voice_of(block)).or_insert(None);
        if let Some(source) = *previous {
            sources.insert(block.id.as_str(), source);
        }
        if !block.hidden && !says_nothing(&block.text) {
            // Реплика без выбранного дубля тоже заслоняет предыдущую реплику этого голоса.
            *previous = continuation_take(block).map(|take| (block, take));
        }
    }
    sources
}

/// Whether automatic stress is part of how this text of the block is voiced: the project asks for it and the block's
/// own language makes the text Russian. Keys and preparation must use the same effective value: a block whose language
/// keeps stress off must not look as though stress had shaped its sound.
pub fn stress_applies(project: &SpeechProject, b: &Block, text: &str) -> bool {
    project.engine_of(b) != speech_engines::catalog::MAT3 &&
        project.settings.auto_stress && crate::text::stress::is_russian(text, project.lang_of(b))
}

/// Ключ синтеза блока: всё, от чего зависит звук. `engine` — движок и его модель с квантом.
/// Only editor inputs enter a new synthesis key. A saved recording's
/// identity is checked separately when evaluating the selected take.
pub fn synth_key(project: &SpeechProject, b: &Block, voice_tag: &str, engine: &str, ref_limit: f64, prep: &str) -> String {
    let source = if b.own_ref.is_some() { None } else { continuation_for(project, b, SpeechProject::editor_voice) };
    let parameters = key_parameters(project, b, project.editor_engine(b), ref_limit);
    let reference = reference_key(project, b, source, ref_limit);
    hash_key(project, b, KEY_VERSION, voice_tag, engine, &parameters, prep, reference.as_deref())
}

// A NUL cannot occur in a library file name. The evidence after it is
// internal to a batch and never part of the ordinary metadata key.
pub(super) fn voice_evidence<'a>(
    signature: &'a str, engine: &str, name: &str,
) -> (&'a str, Result<Option<&'a str>, String>) {
    if engine == speech_engines::voxcpm::ENGINE {
        let revision = signature.strip_prefix(name).and_then(|rest| rest.strip_prefix('|'))
            .and_then(|suffix| suffix.split_once('|')).map(|(digest, _)| digest);
        return (signature, Ok(revision));
    }
    match signature.split_once('\0') {
        Some((label, evidence)) => match evidence.strip_prefix('!') {
            Some(error) => (label, Err(error.to_owned())),
            None => (label, Ok(Some(evidence))),
        },
        None => (signature, Ok(None)),
    }
}

fn synthesis_parameters(project: &SpeechProject, b: &Block, ref_limit: f64) -> String {
    key_parameters(project, b, project.engine_of(b), ref_limit)
}

fn key_parameters(project: &SpeechProject, b: &Block, own: &str, ref_limit: f64) -> String {
    use crate::engines::supertonic;

    let p = project.params_of(b);
    let parameters = if crate::engines::is_cloud(own) {
        String::new()
    } else {
        let seed = match p.seed_mode.as_str() {
            "random" => "random".to_string(),
            mode => format!("{mode}:{}", p.seed),
        };
        if own == speech_engines::catalog::MAT3 {
            format!("{seed}|{ref_limit}|{}", serde_json::to_string(&p.mat3).expect("Mat-TTS options"))
        } else if own == supertonic::ENGINE {
            format!("{}|{}|{seed}", supertonic::inference_steps(p.steps), p.speed)
        } else {
            format!("{}|{}|{}|{}|{seed}|{ref_limit}", p.temperature, p.top_k, p.top_p, p.max_tokens)
        }
    };
    let Some(profile) = &p.model_profile else { return parameters };
    let model = match profile.model_key(own) {
        Ok(key) => key,
        Err(reason) => return format!("!model-profile:{reason}"),
    };
    let request = serde_json::to_string(&profile.request).expect("typed profile fields");
    format!("{parameters}|profile:{model}|{request}")
}

fn reference_key(project: &SpeechProject, b: &Block, source: Option<(&Block, &Take)>, ref_limit: f64) -> Option<String> {
    let profile = project.engine_of(b) == speech_engines::catalog::MAT3 || project.params_of(b).model_profile.is_some();
    if let Some(r) = b.own_ref.as_ref().filter(|r| !profile || !r.file.is_empty()) {
        Some(format!("own-ref:{}:{}:{}", r.file, r.text.trim(), r.whole))
    } else if profile {
        source.filter(|(_, take)| take.duration > 0.5 && take.duration <= ref_limit + 0.5
            && crate::engines::get(project.engine_of(b)).is_some_and(|m| m.continuation))
            .map(|(src, take)| format!("continue:{}", json!([
                src.id, take.file, take.key, take.spoken_text.as_ref().unwrap_or(&take.text)
            ])))
    } else {
        source.map(|(src, take)| format!("continue:{}:{}", src.id, take.file))
    }
}

pub(super) fn indexed_key(
    project: &SpeechProject,
    b: &Block,
    voice_tag: &str,
    engine: &str,
    ref_limit: f64,
    prep: &str,
    source: Option<(&Block, &Take)>,
) -> String {
    let own = project.engine_of(b);
    let parameters = key_parameters(project, b, own, ref_limit);
    let displaced = comparison_replaces_reference(project, b);
    let profile = project.params_of(b).model_profile.is_some();
    let reference = if displaced { None } else { reference_key(project, b, source, ref_limit) };
    let key = |tag: &str| hash_key(project, b, KEY_VERSION, tag, engine, &parameters, prep, reference.as_deref());
    let name = project.voice_of(b);
    let (label, evidence) = voice_evidence(voice_tag, own, name.as_deref().unwrap_or_default());
    if profile || own == speech_engines::catalog::MAT3 {
        return key(voice_tag);
    }
    let Some(name) = name else { return key(label) };
    let Some(suffix) = label.strip_prefix(name.as_str()).and_then(|rest| rest.strip_prefix('|')) else {
        return key(label);
    };
    let mut bindings = recording_bindings(b, own, &name).peekable();
    let migrating = active_take(b).and_then(|take| take.comparison.as_ref())
        .filter(|comparison| comparison.side.engine == own)
        .and_then(|comparison| comparison.library.as_ref()).filter(|v| v.checking_rename);
    if bindings.peek().is_none() && migrating.is_none() {
        return key(label);
    }
    if !displaced && (b.own_ref.as_ref().is_some_and(|r| !r.file.is_empty())
        || (crate::engines::get(own).is_some_and(|m| m.continuation)
            && source.is_some_and(|(_, take)| take.duration > 0.5 && take.duration <= ref_limit + 0.5)))
    {
        return key(label);
    }
    let revision = match evidence {
        Ok(Some(revision)) => revision,
        // Bare metadata cannot distinguish recordings sharing a label.
        // Reproduce a bound key only if the snapshot is unambiguous.
        Ok(None) => {
            if let Some((digest, true)) = bindings.next() {
                if bindings.all(|binding| binding == (digest, true)) {
                    return key(&format!("{digest}|{label}"));
                }
            }
            return key(label);
        }
        Err(error) => {
            tracing::warn!("comparison recording unavailable: {error}");
            return key(&format!("comparison-recording-unavailable:{label}"));
        }
    };
    // Only the rename transaction may migrate the current take in bulk.
    if let Some(library) = migrating.filter(|v| v.name == name) {
        if key(&format!("{revision}|{suffix}")) != library.inputs {
            return key(&format!("changed-rename-inputs:{label}"));
        }
    }
    if content_key_required(b, bindings, revision) {
        key(&format!("{revision}|{label}"))
    } else {
        key(label)
    }
}

pub(super) fn indexed_key_v1(
    project: &SpeechProject,
    b: &Block,
    voice_tag: &str,
    engine: &str,
    ref_limit: f64,
    prep: &str,
    source: Option<(&Block, &Take)>,
) -> String {
    // Only a 20-character candidate can match a stored v1 key. Inferred text
    // preserves history but is not evidence of what the engine actually read.
    if project.params_of(b).model_profile.is_some() || active_take(b).is_some_and(|take| take.text_inferred) {
        return String::new();
    }
    let p = project.params_of(b);
    let seed = if p.seed_mode == "fixed" { p.seed.to_string() } else { "random".into() };
    let parameters = format!("{:.3}|{}|{:.3}|{seed}|{ref_limit:.1}", p.temperature, p.top_k, p.top_p);
    let reference = if comparison_replaces_reference(project, b) { None } else { reference_key(project, b, source, ref_limit) };
    hash_key(project, b, "speech-key-v1", voice_tag, engine, &parameters, prep, reference.as_deref())
}

fn hash_key(
    project: &SpeechProject,
    b: &Block,
    version: &str,
    voice_tag: &str,
    engine: &str,
    parameters: &str,
    prep: &str,
    reference: Option<&str>,
) -> String {
    let mut h = blake3::Hasher::new();
    let matched;
    let reference = if b.match_previous.is_some() {
        matched = match super::jobs::alignment::match_previous(project, b) {
            Ok(previous) => previous.fingerprint,
            Err(reason) => return format!("!match-previous:{reason}"),
        };
        Some(matched.as_str())
    } else {
        reference
    };
    for part in [
        version,
        b.text.trim(),
        b.direction.trim(),
        voice_tag,
        engine,
        parameters,
        project.lang_of(b),
    ] {
        h.update(part.as_bytes());
        h.update(b"\x1f");
    }
    if stress_applies(project, b, &b.text) {
        h.update(b"auto-stress\x1f");
    }
    if let Some(reference) = reference {
        h.update(reference.as_bytes());
        h.update(b"\x1f");
    }
    if !prep.is_empty() {
        h.update(prep.as_bytes());
        h.update(b"\x1f");
    }
    if let (true, Some(a), Some(z)) = (project.settings.timeline, b.start, b.end) {
        let settings = &project.settings;
        let cue = if version == "speech-key-v1" {
            format!("cue:{a:.3}:{z:.3}:{:.2}:{}\x1f", settings.max_stretch, settings.lead_into_silence)
        } else {
            format!("cue:{a}:{z}:{}:{}\x1f", settings.max_stretch, settings.lead_into_silence)
        };
        h.update(cue.as_bytes());
    }
    h.finalize().to_hex()[..20].to_string()
}

// An import compares its before and pending selections again on verification and rollback.
pub(super) fn freeze_selected_sources(project: &mut SpeechProject) {
    if let Err(error) = super::drama_ipa_receipt::publish(project) {
        project.transition_error = Some(error);
    }
    if let Some(doc) = project.performance.as_ref().filter(|doc| !doc.is_empty()) {
        let referenced = referenced_takes(doc);
        for block in project.chapters.iter_mut().flat_map(|chapter| &mut chapter.blocks) {
            let selection = [block.active, block.pinned, approved_number(block)];
            for take in &mut block.takes {
                if !referenced.contains(&(block.id.as_str(), take.n)) {
                    continue;
                }
                if take.text.is_empty() && !block.text.is_empty()
                    && (block.pinned.is_some() || !take.file.is_empty()) && selection.contains(&Some(take.n))
                {
                    take.text.clone_from(&block.text);
                    take.text_inferred = true;
                }
                // take_transcript otherwise treats the inferred book text as recorded speech.
                if take.text_inferred && take.spoken_text.is_none() {
                    take.spoken_text = Some(String::new());
                }
            }
        }
    }
}

pub(super) fn referenced_takes(doc: &types::Performance)
    -> std::collections::HashSet<(&str, u32)>
{
    let history = doc.takes.iter().flatten().map(|entry| (entry.block_id.as_str(), entry.take));
    let previous = doc.plans.iter().flatten().filter_map(|plan| {
        plan.snapshot.transition.previous.as_ref().map(|p| (p.block.as_str(), p.take))
    });
    let selections = doc.plans.iter().flatten().flat_map(|plan| {
        let snapshot = &plan.snapshot;
        let selected = &snapshot.selected;
        [selected.active, selected.approved, selected.pinned].into_iter().flatten()
            .map(move |n| (snapshot.block_id.as_str(), n))
    });
    history.chain(previous).chain(selections).collect()
}

/// A take whose kept edges moved is checked anew: the verdict left on it was about another part of its sound. The
/// active block's failure goes with that verdict: trimming a repaired tail away would otherwise leave the block failed
/// with a take no check can be asked for, so a person could not have it checked again.
pub fn reset_moved_checks(project: &mut SpeechProject, was: &SpeechProject) {
    // Whole-document PUTs cannot replace decisions verified against a server-side montage.
    project.director.clone_from(&was.director);
    project.editor_update = true;
    project.attached_root.clone_from(&was.attached_root);
    // A projected GET omits both private fields. Only an explicit section can replace them.
    if project.performance.is_none() && project.reading_revisions.is_empty()
        && !types::omit_performance(&was.performance)
    {
        project.performance.clone_from(&was.performance);
        project.reading_revisions.clone_from(&was.reading_revisions);
    } else if let Some(replay) = &was.queued_performance {
        // A queued snapshot can refer to a recent acknowledged generation. Compare it
        // with that generation's layout and inputs, never a mixture of generations.
        let source = super::storage::performance_digest(project)
            .ok().and_then(|digest| replay.predecessors.iter()
                .find(|(id, _)| *id == digest));
        if let Some((digest, inputs)) = source {
            if let Ok(prior) = super::storage::performance_digest(was) {
                project.reconcile_book_edit(inputs, prior);
                if project.settings.continuation != inputs.continuation || project.blocks().any(|b| {
                    inputs.sources.get(&b.id).is_some_and(|source| source.active != b.active)
                }) {
                    project.reconcile_chapters(false);
                }
                let mut next = QueuedPerformance::new(prior);
                next.replayed = Some(*digest);
                project.queued_performance = Some(next);
            }
        }
    }
    project.transition_error = super::acting::reconcile_roles(was, project).err();
    if project.ipa_annotations.is_some() {
        project.transition_error = Some("ipa_annotations is read-only".into());
    }
    project.ipa_annotations.clone_from(&was.ipa_annotations);
    let previous: HashMap<_, _> = was.blocks().map(|b| (b.id.as_str(), b)).collect();
    let retained_ids: std::collections::HashSet<_> = project.blocks().map(|b| b.id.as_str()).collect();
    let replaces_approved = previous.values().any(|b| approved_number(b).is_some()
        && !retained_ids.contains(b.id.as_str())) && project.blocks().any(|b| !previous.contains_key(b.id.as_str()));
    if replaces_approved {
        project.transition_error = Some("cannot replace approved block with a new identity".into());
    }
    let recordings: HashMap<_, _> =
        was.blocks().flat_map(|b| b.takes.iter().map(move |t| ((b.id.as_str(), t.n), t))).collect();
    let unverified: std::collections::HashSet<_> = recordings.values()
        .filter(|take| take.source == "own" && !take.file.is_empty()
            && (take.pending_recording.is_some() || take.qc.as_ref().is_some_and(|qc| !qc.ok())))
        .map(|take| take.file.to_lowercase()).collect();
    let mut projected = std::collections::HashSet::new();
    let referenced = project.performance.as_ref().map(referenced_takes);
    for chapter in &mut project.chapters {
        for block in &mut chapter.blocks {
            let old = previous.get(block.id.as_str()).copied();
            if old.is_none() && !replaces_approved {
                // Sanitizing the copy would hide a moved import from the locked recording check.
                if block.takes.iter().any(|t| unverified.contains(&t.file.to_lowercase())) {
                    project.transition_error = Some(format!("block {}: renumbered unverified recording", block.id));
                }
                super::acting::clear_new_block(block);
            }
            block.match_previous = old.and_then(|b| b.match_previous.clone());
            for take in &mut block.takes {
                let prior = recordings.get(&(block.id.as_str(), take.n)).filter(|t| t.file == take.file);
                take.alignment_trial = prior.and_then(|t| t.alignment_trial.clone());
                take.matched_audio = prior.and_then(|t| t.matched_audio.clone());
            }
            if block.own_ref.is_none() && !block.own_ref_cleared {
                block.own_ref = old.and_then(|b| b.own_ref.clone());
            }
            // The editor keeps the PUT response for redo; retain the explicit clear until then.
            block.own_ref_cleared &= block.own_ref.is_none();
            // Agent reads retain only the number, duration and source of a private recording.
            // Restore before comparing cuts or approvals, never over an actual replacement.
            for take in &mut block.takes {
                if !matches!(take.source.as_str(), "own" | "recording" | "private" | "managed") {
                    continue;
                }
                let Some(&prior) = recordings.get(&(block.id.as_str(), take.n)) else { continue };
                let public = Take {
                    n: prior.n, duration: prior.duration, source: prior.source.clone(),
                    native_speed: native_speed_one(), ..Default::default()
                };
                if *take == public {
                    projected.insert((block.id.clone(), take.n));
                    take.clone_from(prior);
                } else if take.source == prior.source && take.file == prior.file
                    && take.created == prior.created && take.bytes == prior.bytes
                    && take.duration == prior.duration
                {
                    // Only the recognition job can complete an import, not a PUT or redo.
                    if prior.pending_recording.is_some() {
                        take.key.clone_from(&prior.key);
                    }
                    take.pending_recording.clone_from(&prior.pending_recording);
                    take.qc.clone_from(&prior.qc);
                }
            }
            reconcile_approval(block, old);
            let id = block.id.clone();
            let active = block.active;
            let mut active_moved = false;
            for take in &mut block.takes {
                let key = (id.as_str(), take.n);
                let prior = recordings.get(&key);
                // PUT captures its response before storage validates the thin disk copy.
                if referenced.as_ref().is_some_and(|refs| refs.contains(&key)) {
                    if let (Some(previous), Some(recorded)) = (old, prior) {
                        if recorded.text_inferred || recorded.text.is_empty() {
                            let source = if recorded.text.is_empty() { &previous.text } else { &recorded.text };
                            if take.text.is_empty() && (recorded.text_inferred || previous.text != block.text) {
                                take.text.clone_from(source);
                            }
                            take.text_inferred = !take.text.is_empty();
                        }
                    }
                }
                // A vote selects an existing render; it cannot issue a new render key.
                take.comparison = None;
                take.key_recording = None;
                take.metadata_recording = None;
                take.recording_rename = None;
                if let Some(previous) = prior.filter(|t| (t.comparison.is_some() || t.key_recording.is_some()
                    || t.metadata_recording.is_some() || t.recording_rename.is_some()) && t.file == take.file) {
                    take.key.clone_from(&previous.key);
                    if previous.source == take.source && previous.created == take.created && previous.bytes == take.bytes
                        && previous.voice == take.voice && previous.engine == take.engine && previous.text == take.text
                    {
                        take.comparison.clone_from(&previous.comparison);
                        take.key_recording.clone_from(&previous.key_recording);
                        take.metadata_recording.clone_from(&previous.metadata_recording);
                        take.recording_rename.clone_from(&previous.recording_rename);
                    }
                }
                // Trimming changes the verdict, not the recording that was rendered.
                take.origin = prior.filter(|t| t.file == take.file && t.key == take.key && t.created == take.created
                    && t.source == take.source && t.bytes == take.bytes).and_then(|t| t.origin.clone());
                if prior.and_then(|t| t.cut) != take.cut {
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
    if project.performance.is_some() && project.performance == was.performance
        && project.reading_revisions == was.reading_revisions
    {
        if let Ok(prior) = super::storage::performance_digest(was) {
            project.reconcile_book_edit(&BookInputs::capture(was), prior);
        }
    }
    project.reconcile_selection(was.selection_inputs());
    freeze_selected_sources(project);
    if project.transition_error.is_none() {
        let replay = project.queued_performance.as_ref().is_some_and(|q| q.replayed.is_some());
        project.transition_error = super::acting::check_transition(was, project, replay, &projected).err();
    }
}

#[derive(Debug)]
pub(super) struct BookInputs {
    continuation: bool,
    lang: String,
    layout: Vec<(String, String, String, bool)>,
    sources: HashMap<String, BlockInputs>,
}

#[derive(Debug)]
struct BlockInputs {
    direction: blake3::Hash,
    parameters: String,
    active: Option<u32>,
    text: blake3::Hash,
    lang: String,
    reference: Option<(blake3::Hash, blake3::Hash, bool)>,
    voice: Option<String>,
    engine: String,
}

impl BookInputs {
    fn reference(b: &Block) -> Option<(blake3::Hash, blake3::Hash, bool)> {
        b.own_ref.as_ref().map(|r| (
            blake3::hash(r.file.as_bytes()), blake3::hash(r.text.as_bytes()), r.whole,
        ))
    }

    pub(super) fn preserves_ids(&self, project: &SpeechProject) -> bool {
        let surviving: std::collections::HashSet<_> = project.blocks().map(|b| &b.id).collect();
        self.sources.keys().all(|id| surviving.contains(id))
    }

    pub(super) fn capture(book: &SpeechProject) -> Self {
        Self {
            continuation: book.settings.continuation,
            lang: book.settings.lang.clone(),
            layout: book.chapters.iter().flat_map(|c| c.blocks.iter().map(move |b| {
                (c.id.clone(), b.id.clone(), b.speaker.clone(), b.hidden)
            })).collect(),
            sources: book.blocks().map(|b| {
                (b.id.clone(), BlockInputs {
                    direction: blake3::hash(b.direction.trim().as_bytes()),
                    parameters: synthesis_parameters(book, b, 0.0),
                    active: b.active,
                    text: blake3::hash(b.text.as_bytes()),
                    lang: b.lang.clone(),
                    reference: Self::reference(b),
                    voice: book.voice_of(b),
                    engine: book.engine_of(b).to_owned(),
                })
            }).collect(),
        }
    }
}

impl SpeechProject {
    // Called only for unchanged V1 input. Never repair an explicitly submitted invalid document.
    pub(super) fn reconcile_book_edit(&mut self, before: &BookInputs, prior: [u8; 32]) {
        let structural = self.chapters.iter().flat_map(|c| c.blocks.iter().map(move |b| {
            (&c.id, &b.id, &b.speaker, b.hidden)
        })).ne(before.layout.iter().map(|(c, b, s, h)| (c, b, s, *h)));
        let mut changed_text = std::collections::HashSet::new();
        let mut references = std::collections::HashSet::new();
        let mut casting = std::collections::HashSet::new();
        let mut synthesis = std::collections::HashSet::new();
        let mut languages = std::collections::HashSet::new();
        for b in self.blocks() {
            if let Some(source) = before.sources.get(&b.id) {
                if source.direction != blake3::hash(b.direction.trim().as_bytes())
                    || source.parameters != synthesis_parameters(self, b, 0.0)
                {
                    synthesis.insert(b.id.clone());
                }
                if source.lang != b.lang {
                    languages.insert(b.id.clone());
                }
                if source.text != blake3::hash(b.text.as_bytes()) {
                    changed_text.insert(b.id.clone());
                }
                if source.reference != BookInputs::reference(b) {
                    references.insert(b.id.clone());
                }
                if source.voice != self.voice_of(b) || source.engine != self.engine_of(b) {
                    casting.insert(b.id.clone());
                }
            }
        }
        let language_changed = self.settings.lang != before.lang;
        if !structural && changed_text.is_empty() && references.is_empty() && casting.is_empty()
            && synthesis.is_empty() && languages.is_empty() && !language_changed {
            return;
        }
        let Some(doc) = &mut self.performance else { return };
        let role_languages: HashMap<_, _> = doc.characters.iter().flatten()
            .filter_map(|role| Some((&role.speaker, role.speech_lang.as_deref()?))).collect();
        let speakers: HashMap<_, _> = self.chapters.iter().flat_map(|c| &c.blocks)
            .map(|b| (&b.id, b)).collect();
        let inherited = |id: &String, language: &types::LanguagePlan| {
            let Some(line) = speakers.get(id) else { return true };
            let role = role_languages.get(&line.speaker).copied();
            language.check_block_language(&self.settings.lang, role, &line.lang).is_err()
        };
        let previous_speakers: HashMap<_, _> = before.layout.iter()
            .map(|(_, block, speaker, _)| (block, speaker)).collect();
        for binding in doc.bindings.iter_mut().flatten() {
            if let (Some(previous), Some(current)) =
                (previous_speakers.get(&binding.block_id), speakers.get(&binding.block_id))
            {
                if **previous != current.speaker {
                    binding.sample = None;
                }
            }
            if changed_text.contains(&binding.block_id) {
                binding.reading = None;
                binding.language_plan = None;
                binding.focus = None;
                binding.pauses = None;
                if binding.sample.as_ref().is_some_and(|s| s.purpose == types::Purpose::Line) {
                    binding.sample = None;
                }
            } else if binding.language_plan.as_ref().is_some_and(|lang| inherited(&binding.block_id, lang)) {
                binding.language_plan = None;
            }
        }
        let retained: std::collections::HashSet<_> = doc.takes.iter().flatten().map(|t| &t.plan_id).collect();
        if let Some(plans) = &mut doc.plans {
            plans.retain(|p| {
                let snap = &p.snapshot;
                let changed_reference = references.contains(&snap.block_id) && p.voice_kind == types::VoiceKind::Clone
                    && matches!(snap.transition.source, types::Source::Library | types::Source::OwnRef | types::Source::Continuation);
                let changed_cast = casting.contains(&snap.block_id)
                    || (snap.transition.mode == types::LinkMode::Live && snap.transition.previous.as_ref()
                        .is_some_and(|prev| casting.contains(&prev.block)));
                let changed_language = languages.contains(&snap.block_id)
                    || snap.transition.previous.as_ref().is_some_and(|prev| languages.contains(&prev.block));
                retained.contains(&p.id) || (!synthesis.contains(&snap.block_id)
                    && !changed_language && !changed_text.contains(&snap.block_id)
                    && !changed_cast && !changed_reference && !inherited(&snap.block_id, &snap.language_plan))
            });
        }
        self.queued_performance = Some(QueuedPerformance::new(prior));
        self.reconcile_chapters(false);
    }
}

pub fn approved_number(b: &Block) -> Option<u32> {
    if b.review != "approved" || (b.approved_take_inferred && b.approved_take.is_none()) {
        return None;
    }
    let n = b.approved_take.or(b.active)?;
    (b.takes.iter().filter(|t| t.n == n).count() == 1).then_some(n)
}

pub fn active_approved(b: &Block) -> bool {
    b.active.is_some() && approved_number(b) == b.active
}

pub(super) fn infer_approvals(project: &mut SpeechProject) {
    for block in project.chapters.iter_mut().flat_map(|c| &mut c.blocks) {
        // Storage calls this only after attaching the workspace dictionary. A package
        // is saved first, so its unverified claims are already gone at this boundary.
        for take in &mut block.takes {
            if let Some(rename) = &mut take.recording_rename {
                rename.trusted = true;
            }
            if let Some(voice) = take.comparison.as_mut().and_then(|choice| choice.library.as_mut()) {
                voice.trusted = true;
            }
            if let Some(TakeOrigin::Unverified { claim }) = &mut take.origin {
                if let Some(rendered) = claim.take() {
                    take.origin = Some(*rendered);
                }
            }
        }
        if block.approved_take.is_none() {
            block.approved_take = approved_number(block);
            if block.approved_take.is_some() {
                block.approved_take_inferred = true;
            }
        }
    }
    // QC decodes the disk snapshot independently and enters through this
    // same legacy normalization step before comparing the selected takes.
    freeze_selected_sources(project);
}

fn reconcile_approval(block: &mut Block, previous: Option<&Block>) {
    if matches!(block.review.as_str(), "" | "fix") {
        block.approved_take = None;
        block.approved_take_inferred = false;
        return;
    }
    if block.review != "approved" || (block.approved_take_inferred && block.approved_take.is_none()) {
        return;
    }
    let Some(old) = previous else {
        // A copied block with a new id has no review history.
        block.review.clear();
        block.approved_take = None;
        block.approved_take_inferred = false;
        return;
    };
    let prior = approved_number(old);
    // Leave a conflicting inference intact for the locked snapshot check.
    if block.approved_take_inferred && block.approved_take != prior {
        return;
    }
    if old.review == "approved" && prior.is_none() && (old.approved_take.is_some() || old.approved_take_inferred) {
        block.review.clear();
        block.approved_take = None;
        block.approved_take_inferred = false;
        return;
    }
    if old.review != "approved" || (block.approved_take.is_some() && block.approved_take != prior) {
        if block.approved_take.is_none() {
            block.approved_take = block.active;
        }
        if block.active.is_some() && block.approved_take == block.active {
            block.approved_take_inferred = false;
        } else {
            // Leave an inconsistent pair for validation rather than approving an unselected take.
            block.review.clear();
        }
        return;
    }
    if let Some(n) = prior {
        let before = old.takes.iter().find(|t| t.n == n).expect("approved take");
        if block.takes.iter().any(|t| t.n == n && t.file == before.file && t.cut == before.cut
            && t.source == before.source && t.created == before.created && t.bytes == before.bytes
            && t.duration == before.duration)
        {
            block.approved_take = Some(n);
            block.approved_take_inferred = old.approved_take_inferred || old.approved_take.is_none();
            return;
        }
    } else if block.active.is_none() {
        return;
    }
    // Leaving only "approved" would re-infer a different recording on reopen.
    block.review.clear();
    block.approved_take = None;
    block.approved_take_inferred = false;
}

pub fn silent_for(project: &SpeechProject, b: &Block) -> bool {
    if says_nothing(&b.text) {
        return true;
    }
    let engine = project.engine_of(b);
    if engine != crate::engines::models::DRAMA_TTS {
        return false;
    }
    // A recording or an approved take can carry sound even when Drama would have nothing to synthesize.
    if active_take(b).is_some_and(|take| take.source == "own") || active_approved(b) {
        return false;
    }
    let speech = super::text::projected_speech(&b.text, project.lang_of(b), engine, false);
    says_nothing(&speech)
}

pub fn status_for(project: &SpeechProject, b: &Block, key: &str) -> &'static str {
    if b.hidden || silent_for(project, b) {
        return "skipped";
    }
    take_status(b, key)
}

pub fn status(b: &Block, key: &str) -> &'static str {
    if says_nothing(&b.text) || b.hidden {
        return "skipped";
    }
    take_status(b, key)
}

fn active_take(b: &Block) -> Option<&Take> {
    b.active.and_then(|n| b.takes.iter().find(|t| t.n == n))
}

fn take_status(b: &Block, key: &str) -> &'static str {
    let active = active_take(b);
    if b.match_previous.is_some() && active.is_some_and(|t| t.key != key || t.matched_audio.is_none() || key.starts_with('!')) {
        return "stale";
    }
    if active.is_some_and(|t| t.pending_recording.is_some()) {
        return "pending";
    }
    // A take the person listened to and approved is the block's voice: the check and the text having changed since do
    // not take it away — the approval is the reader's decision, and that take is what they want exported.
    if active_approved(b) {
        return "ready";
    }
    if b.error.as_ref().is_some_and(|e| e.key == key) {
        return "failed";
    }
    match active {
        None if b.takes.is_empty() => "pending",
        None => "stale",
        Some(t) if matches!(t.source.as_str(), "own" | "own-fragment") && t.key == key && t.qc.as_ref().is_some_and(|q| !q.ok()) => "failed",
        Some(t) if t.key == key && !key.starts_with("!dictionary-error") => "ready",
        Some(_) => "stale",
    }
}

/// Whether a text has not a letter or a digit to say once its synthesis markup is left out: empty, a scene break such as
/// `* * *` or `—`, or pauses alone. Voicing makes nothing of it, so it is never waited for.
pub fn says_nothing(text: &str) -> bool {
    !crate::speech::text::visible(text).chars().any(char::is_alphanumeric)
}

/// The pause after the block before a scene break (`* * *`), which is no block of its own.
pub const SCENE_BREAK_MS: i64 = 1500;

/// The blocks of a text as `split_text_lines` cuts it; a line with nothing to say is no block: the block before it
/// keeps a scene's pause instead.
pub fn blocks_of(text: &str, narrator: &str, lines: Option<&str>) -> Vec<Block> {
    blocks_of_with_limit(text, narrator, lines, BLOCK_CHARS)
}

pub fn blocks_of_with_limit(text: &str, narrator: &str, lines: Option<&str>, limit: usize) -> Vec<Block> {
    blocks_of_with_limit_and_check(text, narrator, lines, limit, &|| Ok(())).expect("the default splitter cannot be cancelled")
}

pub(crate) fn blocks_of_with_limit_and_check(
    text: &str,
    narrator: &str,
    lines: Option<&str>,
    limit: usize,
    check: &dyn Fn() -> Result<(), String>,
) -> Result<Vec<Block>, String> {
    check()?;
    let parts = split_text_lines_checked(text, narrator, lines, limit, check)?;
    check()?;
    Ok(blocks_from_parts(parts, "paragraphs"))
}

fn blocks_from_parts(parts: Vec<(String, String)>, split: &str) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::new();
    for (speaker, text) in parts {
        if text == "* * *" || (!matches!(split, "lines" | "blank") && says_nothing(&text)) {
            if let Some(prev) = out.last_mut() {
                prev.pause_ms = Some(prev.pause_ms.unwrap_or(0).max(SCENE_BREAK_MS));
            }
            continue;
        }
        if split == "blank" && says_nothing(&text) {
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
    let (true, Some(_), Some(_)) = (project.settings.timeline, b.start, b.end) else { return None };
    let compiled = crate::text::pron_dict::compiled(&project.dictionary);
    let mut timed = project.blocks().filter(|x| !x.hidden && x.start.is_some());
    let mut previous = 0.0;
    while let Some(line) = timed.next() {
        if line.id == b.id {
            return forecast_with_next(project, b, timed.next().and_then(|x| x.start), previous, &compiled);
        }
        previous = line.end.unwrap_or(0.0);
    }
    forecast_with_next(project, b, None, 0.0, &compiled)
}

pub(super) fn cue_neighbors(project: &SpeechProject) -> HashMap<&str, (Option<f64>, f64)> {
    let mut neighbors = HashMap::new();
    let mut timed = project.blocks()
        .inspect(|_| {
            #[cfg(test)]
            tests::START_VISITS.with(|visits| visits.set(visits.get() + 1));
        })
        .filter(|b| !b.hidden && b.start.is_some()).peekable();
    let mut previous = 0.0;
    while let Some(block) = timed.next() {
        let next = timed.peek().and_then(|b| b.start);
        neighbors.entry(block.id.as_str()).or_insert((next, previous));
        previous = block.end.unwrap_or(0.0);
    }
    neighbors
}

fn forecast_with_next(
    project: &SpeechProject, b: &Block, next: Option<f64>, previous: f64, compiled: &crate::text::pron_dict::Compiled,
) -> Option<&'static str> {
    let (true, Some(start), Some(end)) = (project.settings.timeline, b.start, b.end) else { return None };
    let cue = super::jobs::ForecastCue::new(project, start, end, next, previous);
    let take = b.takes.iter().find(|t| Some(t.n) == b.active && t.duration.is_finite() && t.duration > 0.0);
    let seconds = match take {
        Some(t) => super::jobs::stored_seconds(project, b, t).unwrap_or(t.duration),
        None => {
            let voice = project.voice_of(b);
            let scope = if crate::engines::is_cloud(project.engine_of(b)) {
                Some(project.settings.cloud_voice.trim()).filter(|name| !name.is_empty())
            } else { voice.as_deref() };
            let draft = super::jobs::forecast_draft(project, b, scope, compiled);
            super::jobs::table_seconds(project, b, &draft.prepared.text, &draft.lang)
        }
    };
    Some(fit_label(cue.verdict(seconds, take.map(|t| t.fit_lead))))
}

pub(super) fn fit_label(verdict: dub_core::fit::Verdict) -> &'static str {
    match verdict {
        dub_core::fit::Verdict::Fits => "fits",
        dub_core::fit::Verdict::Tight => "tight",
        dub_core::fit::Verdict::Impossible => "impossible",
    }
}

#[cfg(test)]
pub fn with_status(project: &SpeechProject, keys: &BTreeMap<String, String>) -> Value {
    status_snapshot(project, keys, None)
}

pub(super) fn status_snapshot(project: &SpeechProject, keys: &BTreeMap<String, String>, fits: Option<&BTreeMap<String, &'static str>>) -> Value {
    let mut v = serde_json::to_value(project).unwrap_or(Value::Null);
    // Keep null in the editor snapshot, not in project.json. Agent projection removes this field.
    for (chapter_index, chapter) in project.chapters.iter().enumerate() {
        for (block_index, block) in chapter.blocks.iter().enumerate() {
            if block.own_ref_cleared && block.own_ref.is_none() {
                v["chapters"][chapter_index]["blocks"][block_index]["own_ref"] = Value::Null;
            }
        }
    }
    let timeline = (fits.is_none() && project.settings.timeline).then(|| (cue_neighbors(project), crate::text::pron_dict::compiled(&project.dictionary)));
    let st: serde_json::Map<String, Value> = project
        .blocks()
        .map(|b| {
            let key = keys.get(&b.id).cloned().unwrap_or_default();
            let state = status_for(project, b, &key);
            let mut entry = json!({ "state": state, "key": key });
            if state != "skipped" {
                if !key.is_empty() && !key.starts_with('!') {
                    if let Some(next) = super::jobs::next_seed(project, b) {
                        entry["next_seed"] = next;
                    }
                }
                if let Some(fit) = fits.and_then(|map| map.get(&b.id)) {
                    entry["fit"] = json!(fit);
                } else if let Some((neighbors, compiled)) = &timeline {
                    let (next, previous) = neighbors.get(b.id.as_str()).copied().unwrap_or_default();
                    if let Some(fit) = forecast_with_next(project, b, next, previous, compiled) {
                        entry["fit"] = json!(fit);
                    }
                }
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
    fn adapter_inheritance_is_independent_of_sampling_and_engine_switches() {
        use crate::voices::voxcpm_apply::Choice;
        let mut project = from_lines("Book", "Hello.", "Reader");
        let vox = speech_engines::voxcpm::ENGINE;
        project.settings.engine = vox.into();
        project.settings.one_voice = false;
        let mut block = project.blocks().next().unwrap().clone();
        let choice = |id: &str| Choice::Use { adapter_id: id.into(), scale: None };
        block.params = Some(Params { temperature: 0.7, ..Default::default() });
        assert_eq!(project.voxcpm_adapter(&block), None);
        project.settings.params.voxcpm_adapter = choice("project");
        assert_eq!(project.voxcpm_adapter(&block), Some("project"));
        project.cast_params.insert(block.speaker.clone(), Params {
            voxcpm_adapter: choice("role"), ..Default::default()
        });
        assert_eq!(project.voxcpm_adapter(&block), Some("role"));
        assert_eq!(project.params_of(&block).temperature, 0.7);
        block.params.as_mut().unwrap().voxcpm_adapter = Choice::Off {};
        assert_eq!(project.voxcpm_adapter(&block), None);
        block.params.as_mut().unwrap().voxcpm_adapter = choice("block");
        assert_eq!(project.voxcpm_adapter(&block), Some("block"));
        project.settings.one_voice = true;
        assert_eq!(project.voxcpm_adapter(&block), Some("project"));
        project.settings.one_voice = false;
        project.settings.engine = "higgs".into();
        assert_eq!(project.voxcpm_adapter(&block), None);
        project.settings.engine = vox.into();
        assert_eq!(project.voxcpm_adapter(&block), Some("block"));
    }

    thread_local! {
        pub(super) static START_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static CONTINUATION_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    fn original_key(project: &SpeechProject, b: &Block, prep: &str, source: Option<(&Block, &Take)>) -> String {
        let p = project.params_of(b);
        let seed = if p.seed_mode == "fixed" { p.seed.to_string() } else { "random".into() };
        let mut input = format!(
            "speech-key-v1\x1f{}\x1f{}\x1fvoice\x1fhiggs:q8_0\x1f{:.3}|{}|{:.3}|{seed}|12.5\x1f{}\x1f",
            b.text.trim(), b.direction.trim(), p.temperature, p.top_k, p.top_p, project.lang_of(b),
        );
        if stress_applies(project, b, &b.text) {
            input.push_str("auto-stress\x1f");
        }
        if let Some(r) = &b.own_ref {
            input.push_str(&format!("own-ref:{}:{}:{}\x1f", r.file, r.text.trim(), r.whole));
        } else if let Some((previous, take)) = source {
            input.push_str(&format!("continue:{}:{}\x1f", previous.id, take.file));
        }
        if !prep.is_empty() {
            input.push_str(prep);
            input.push('\x1f');
        }
        if let (true, Some(start), Some(end)) = (project.settings.timeline, b.start, b.end) {
            input.push_str(&format!(
                "cue:{start:.3}:{end:.3}:{:.2}:{}\x1f", project.settings.max_stretch, project.settings.lead_into_silence,
            ));
        }
        blake3::hash(input.as_bytes()).to_hex()[..20].to_string()
    }

    fn check_continuation(project: &SpeechProject, b: &Block, source: Option<(&Block, &Take)>) {
        let direct = continuation_source(project, b);
        assert_eq!(
            source.map(|(block, take)| (&block.id, take.n, &take.file)),
            direct.map(|(block, take)| (&block.id, take.n, &take.file)),
            "source for {}", b.id,
        );
        for prep in ["", "dictionary|adapter"] {
            let expected = original_key(project, b, prep, direct);
            assert_eq!(indexed_key_v1(project, b, "voice", "higgs:q8_0", 12.5, prep, source), expected, "{}", b.id);
            let current = indexed_key(project, b, "voice", "higgs:q8_0", 12.5, prep, source);
            assert_ne!(current, expected);
            assert_eq!(synth_key(project, b, "voice", "higgs:q8_0", 12.5, prep), current, "{}", b.id);
        }
    }

    fn check_continuations(project: &SpeechProject) -> HashMap<&str, (&Block, &Take)> {
        CONTINUATION_VISITS.set(0);
        let index = continuation_index(project);
        for b in project.blocks() {
            check_continuation(project, b, index.get(b.id.as_str()).copied());
        }
        assert_eq!(CONTINUATION_VISITS.get(), if project.settings.continuation { project.blocks().count() } else { 0 });
        index
    }

    #[test]
    fn continuation_uses_the_nearest_speaking_block_of_each_effective_voice() {
        let line = |id: &str, speaker: &str| Block {
            id: id.into(), speaker: speaker.into(), text: "Да.".into(),
            takes: vec![Take { n: 7, file: format!("{id}.wav"), ..Default::default() }],
            active: Some(7), ..Default::default()
        };
        let mut project = SpeechProject::default();
        project.settings.continuation = true;
        project.settings.lang = "ru".into();
        project.settings.lang_voices.insert("en".into(), "English".into());
        project.cast.insert("А".into(), "Shared".into());
        project.cast.insert("Б".into(), "Shared".into());
        project.chapters = vec![
            Chapter { id: "one".into(), blocks: vec![
                line("first", "А"),
                line("base", "Н"),
                Block { lang: "en".into(), ..line("english", "А") },
                Block { hidden: true, ..line("hidden", "Б") },
                Block { text: "* * *".into(), ..line("break", "А") },
            ], ..Default::default() },
            Chapter { id: "empty".into(), ..Default::default() },
            Chapter { id: "two".into(), blocks: vec![
                Block { active: None, pinned: Some(7), ..line("missing", "Б") },
                Block { voice: Some("English".into()), ..line("explicit", "Б") },
                Block { voice: Some(String::new()), ..line("unvoiced", "Н") },
                line("after-missing", "А"),
                Block { active: Some(8), ..line("invalid", "Б") },
                line("after-invalid", "А"),
            ], ..Default::default() },
        ];
        let index = check_continuations(&project);
        assert!(!index.contains_key("first"));
        for id in ["hidden", "break", "missing"] {
            assert_eq!(index[id].0.id, "first");
        }
        assert_eq!(index["explicit"].0.id, "english");
        assert_eq!(index["unvoiced"].0.id, "base");
        assert!(!index.contains_key("after-missing"));
        assert!(!index.contains_key("after-invalid"));

        project.block_mut("missing").unwrap().hidden = true;
        project.block_mut("invalid").unwrap().text = "—".into();
        let index = check_continuations(&project);
        assert_eq!(index["after-missing"].0.id, "first");
        assert_eq!(index["after-invalid"].0.id, "after-missing");
        project.settings.voice = Some("Narrator".into());
        project.settings.one_voice = true;
        assert_eq!(check_continuations(&project)["unvoiced"].0.id, "explicit");
        project.chapters.swap(0, 2);
        assert_eq!(check_continuations(&project)["first"].0.id, "after-invalid");
        project.settings.continuation = false;
        assert!(check_continuations(&project).is_empty());
    }

    #[test]
    fn continuation_keys_use_the_selected_file_and_the_probes_own_text_or_reference() {
        let mut project = from_lines("test", "Раз.\nДва.\nТри.", "Н");
        project.settings.continuation = true;
        project.settings.timeline = true;
        project.settings.params.seed_mode = "fixed".into();
        let blocks = &mut project.chapters[0].blocks;
        blocks[0].takes = vec![
            Take { n: 5, file: "same.wav".into(), ..Default::default() },
            Take { n: 9, file: "other.wav".into(), ..Default::default() },
            Take { n: 2, file: "same.wav".into(), ..Default::default() },
        ];
        blocks[0].pinned = Some(9);
        blocks[1].direction = "  тихо  ".into();
        blocks[1].start = Some(1.2345);
        blocks[1].end = Some(3.75);
        blocks[1].takes.push(Take { n: 4, file: "second.wav".into(), ..Default::default() });
        blocks[1].active = Some(4);
        blocks[2].own_ref = Some(OwnRef { file: "own.wav".into(), text: " свой ".into(), whole: true });

        let mut select = |n| {
            project.chapters[0].blocks[0].active = Some(n);
            let index = check_continuations(&project);
            let b = &project.chapters[0].blocks[1];
            let mut probe = b.clone();
            probe.text = " Новая реплика. ".into();
            let source = index.get(probe.id.as_str()).copied();
            assert_eq!(source.unwrap().1.n, n);
            check_continuation(&project, &probe, source);
            let key = |block: &Block, source| indexed_key(&project, block, "voice", "higgs:q8_0", 12.5, "", source);
            assert_eq!(indexed_key_v1(&project, b, "voice", "higgs:q8_0", 12.5, "", None), original_key(&project, b, "", None));
            assert_ne!(key(b, None), key(b, source));
            assert_ne!(key(&probe, source), key(b, source));
            key(b, source)
        };
        let first = select(5);
        assert_eq!(first, select(2));
        assert_ne!(first, select(9));
    }

    #[test]
    fn continuation_index_visits_each_of_4500_blocks_once() {
        let mut project = SpeechProject::default();
        project.settings.continuation = true;
        for chapter in 0..9 {
            let blocks = (0..500).map(|row| {
                let i = chapter * 500 + row;
                Block {
                    id: i.to_string(),
                    voice: (i % 4 != 0).then(|| format!("voice-{}", i % 4)),
                    text: if i % 23 == 0 { "* * *".into() } else { "Одинаковая реплика. ".repeat(13) },
                    hidden: i % 13 == 0,
                    takes: vec![Take { n: 3, file: format!("{i}.wav"), ..Default::default() }],
                    active: (i % 17 != 0).then_some(3),
                    ..Default::default()
                }
            }).collect();
            project.chapters.push(Chapter { id: chapter.to_string(), blocks, ..Default::default() });
        }
        assert!(project.blocks().map(|b| b.text.chars().count()).sum::<usize>() >= 1_000_000);
        let index = check_continuations(&project);
        assert_eq!(CONTINUATION_VISITS.get(), 4_500);
        assert!(index.len() > 4_000);
    }

    fn direct_forecast(project: &SpeechProject, block: &Block, visits: &mut usize) -> Option<&'static str> {
        let (true, Some(start), Some(end)) = (project.settings.timeline, block.start, block.end) else { return None };
        let timed: Vec<&Block> = project.blocks()
            .inspect(|_| *visits += 1)
            .filter(|b| !b.hidden && b.start.is_some())
            .collect();
        let index = timed.iter().position(|b| b.id == block.id);
        let next = index.and_then(|i| timed.get(i + 1)).and_then(|b| b.start);
        let previous = index.and_then(|i| i.checked_sub(1)).and_then(|i| timed[i].end).unwrap_or(0.0);
        let rules = dub_core::fit::FitRules { speech_rate_on: false, qc_duration: true, max_stretch: project.settings.max_stretch, lead_into_silence: project.settings.lead_into_silence };
        let mut slot = dub_core::fit::slot(start, end, start, next.unwrap_or(end + 3600.0), &rules);
        let lang = match project.settings.lang.as_str() {
            "auto" if crate::text::stress::is_russian(&block.text, "auto") => "ru",
            "auto" => "en",
            lang => lang,
        };
        let est = dub_core::fit::estimate(&crate::speech::text::visible(&block.text), dub_core::fit::table_cps(lang));
        let lead = dub_core::fit::lead(est, &slot, (start - previous).max(0.0), &rules);
        slot.target = (next.unwrap_or(end) - start).max(0.0) + lead;
        if slot.target == 0.0 && est > 0.0 { return Some("impossible"); }
        Some(match dub_core::fit::verdict(est, &slot, &rules) {
            dub_core::fit::Verdict::Fits => "fits",
            dub_core::fit::Verdict::Tight => "tight",
            dub_core::fit::Verdict::Impossible => "impossible",
        })
    }

    fn direct_status(project: &SpeechProject, keys: &BTreeMap<String, String>) -> (Value, usize) {
        let mut visits = 0;
        let mut value = serde_json::to_value(project).unwrap();
        let mut statuses = serde_json::Map::new();
        for block in project.blocks() {
            let key = keys.get(&block.id).map(String::as_str).unwrap_or_default();
            let state = status_for(project, block, key);
            let mut entry = json!({ "state": state, "key": key });
            if state != "skipped" {
                if let Some(fit) = direct_forecast(project, block, &mut visits) {
                    entry["fit"] = json!(fit);
                }
            }
            statuses.insert(block.id.clone(), entry);
        }
        value["status"] = Value::Object(statuses);
        (value, visits)
    }

    #[test]
    fn timeline_status_matches_direct_search_on_each_snapshot() {
        let cue = |id: &str, text: &str, start, end| Block {
            id: id.into(), text: text.into(), start, end, ..Default::default()
        };
        let first = vec![
            cue("dup", "Раз.", Some(1.0), Some(1.5)),
            cue("cross", "Across chapters.", Some(3.0), Some(3.5)),
            Block { hidden: true, ..cue("hidden", "Скрытая реплика.", Some(3.1), Some(3.9)) },
            cue("end", "Only end.", None, Some(4.0)),
        ];
        let second = vec![
            cue("start", "Only start.", Some(3.0), None),
            cue("late", "Later.", Some(8.0), Some(9.0)),
            cue("early", "Раньше.", Some(2.0), Some(2.3)),
            cue("dup", "A different line.", Some(4.0), Some(4.5)),
            cue("last", "Конец.", Some(7.0), Some(7.1)),
        ];
        let mut project = SpeechProject::default();
        project.settings.timeline = true;
        project.settings.max_stretch = 1.6;
        project.chapters = vec![
            Chapter { id: "one".into(), blocks: first, ..Default::default() },
            Chapter { id: "empty".into(), ..Default::default() },
            Chapter { id: "two".into(), blocks: second, ..Default::default() },
        ];
        let keys = BTreeMap::from([("cross".into(), "known".into()), ("hidden".into(), "other".into())]);
        let check = |project: &SpeechProject| {
            START_VISITS.set(0);
            assert_eq!(with_status(project, &keys), direct_status(project, &keys).0);
            assert_eq!(START_VISITS.get(), if project.settings.timeline { project.blocks().count() } else { 0 });
            for block in project.blocks() {
                assert_eq!(fit_forecast(project, block), direct_forecast(project, block, &mut 0), "{}", block.id);
            }
        };
        check(&project);
        let starts = cue_neighbors(&project);
        assert_eq!(starts["dup"].0, Some(3.0));
        assert_eq!(starts["cross"].0, Some(3.0));
        assert_eq!(starts["late"].0, Some(2.0));
        assert_eq!(starts["last"].0, None);
        assert!(fit_forecast(&project, &project.chapters[0].blocks[2]).is_some());

        project.chapters[0].blocks[2].hidden = false;
        project.chapters[2].blocks.swap(0, 1);
        project.chapters[2].blocks[1].start = Some(6.0);
        project.settings.lang = "fr".into();
        check(&project);
        project.settings.timeline = false;
        check(&project);
    }

    #[test]
    fn timeline_status_visits_boundaries_once_for_5000_blocks() {
        const COUNT: usize = 5_000;
        let blocks = (0..COUNT).map(|i| Block {
            id: i.to_string(),
            text: "A short line.".into(),
            start: Some(i as f64),
            end: Some(i as f64 + 0.5),
            ..Default::default()
        }).collect();
        let mut project = SpeechProject::default();
        project.settings.timeline = true;
        project.chapters.push(Chapter { id: "book".into(), blocks, ..Default::default() });
        let keys = BTreeMap::new();
        let (expected, visits) = direct_status(&project, &keys);
        assert_eq!(visits, COUNT * COUNT);
        START_VISITS.set(0);
        let actual = with_status(&project, &keys);
        assert_eq!(START_VISITS.get(), COUNT);
        assert_eq!(actual["status"].as_object().unwrap().len(), COUNT);
        assert_eq!(actual, expected);
    }

    #[test]
    fn all_script_splits_keep_more_than_eight_roles_and_repeated_lines() {
        let names = ["Анна", "Борис", "Вера", "Глеб", "Дарья", "Егор", "Жанна", "Зоя", "Игорь", "安娜", "Анна"];
        let text = names.iter().map(|name| match *name {
            "Борис" => "[Борис] Да.".to_string(),
            "安娜" => "安娜：Да.".to_string(),
            _ => format!("{name}: Да."),
        }).collect::<Vec<_>>().join("\r");
        for split in ["paragraphs", "lines", "blank"] {
            let chapters = chapters_from_text(&text, split, "Н");
            let blocks = &chapters[0].blocks;
            assert_eq!(blocks.iter().map(|b| b.speaker.as_str()).collect::<Vec<_>>(), names, "{split}");
            assert!(blocks.iter().all(|b| b.text == "Да."));
        }
    }

    #[test]
    fn sparse_dialogue_keeps_explicit_and_repeated_names_not_prose_or_markup() {
        let text = [
            "Стемнело.", "Анна: Да.", "Дверь открылась.", "[Борис] Кто там?", "安娜：是我。", "Анна: Да.",
            "Внимание: поезд", "Взять с собой: паспорт.", "В 12:00", "[12:30] Привет.", "12: 34", "https://example.org",
            "[pause 500ms] Ждём.", "[rate:0.8] Тише.", "[laughs] Ха!", "[sighs] Да.", "[шум] На улице.",
        ];
        let project = from_lines("x", &text.join("\n"), "Н");
        let blocks = &project.chapters[0].blocks;
        assert_eq!(blocks.len(), text.len());
        for (i, block) in blocks.iter().enumerate() {
            let expected = match i {
                1 | 5 => ("Анна", "Да."),
                3 => ("Борис", "Кто там?"),
                4 => ("安娜", "是我。"),
                _ => ("Н", text[i]),
            };
            assert_eq!((block.speaker.as_str(), block.text.as_str()), expected);
        }
        let prose = from_lines("x", &text[6..].join("\n"), "Н");
        assert!(prose.blocks().all(|b| b.speaker == "Н"));
    }

    #[test]
    fn continuations_and_scene_breaks_respect_paragraphs_and_line_endings() {
        for newline in ["\n", "\r\n", "\r"] {
            let text = "Анна: Раз.\nЕщё.\n \u{a0} \nПроза.\nБорис: Два.\n* * *\n* * *\nКонец.\nАнна: Три.".replace('\n', newline);
            for split in ["paragraphs", "blank", "lines"] {
                let chapters = chapters_from_text(&text, split, "Н");
                let blocks = &chapters[0].blocks;
                let mut expected = if split == "lines" {
                    vec![("Анна", "Раз.", None), ("Н", "Ещё.", None)]
                } else {
                    vec![("Анна", "Раз. Ещё.", None)]
                };
                expected.extend([("Н", "Проза.", None), ("Борис", "Два.", Some(1500)), ("Н", "Конец.", None), ("Анна", "Три.", None)]);
                let actual: Vec<_> = blocks.iter().map(|b| (b.speaker.as_str(), b.text.as_str(), b.pause_ms)).collect();
                assert_eq!(actual, expected, "{split} {newline:?}");
            }
        }
    }

    #[test]
    fn chapters_share_dialogue_evidence_but_not_text_or_pauses() {
        let marked = "# Первая\rАнна: Привет!\r---\r* * *\rБорис: Привет!\r# Пустая";
        let chapters = chapters_from_text(marked, "markers", "Н");
        assert_eq!(chapters.len(), 2);
        assert_eq!((chapters[0].title.as_str(), chapters[1].title.as_str()), ("Первая", ""));
        let files = [
            ("one.part.txt".to_string(), "Анна: Привет!".to_string()),
            ("skip.txt".to_string(), "\r\u{a0}".to_string()),
            ("two.md".to_string(), "* * *\r\nБорис: Привет!".to_string()),
        ];
        let mut sets = vec![chapters];
        for split in ["paragraphs", "blank", "lines"] {
            let project = from_files_split("x", &files, "Н", split);
            assert_eq!(project.chapters.len(), 2);
            assert_eq!((project.chapters[0].title.as_str(), project.chapters[1].title.as_str()), ("one.part", "two"));
            sets.push(project.chapters);
        }
        for chapters in sets {
            for (chapter, speaker) in chapters.iter().zip(["Анна", "Борис"]) {
                assert_eq!(chapter.blocks.len(), 1);
                let b = &chapter.blocks[0];
                assert_eq!((b.speaker.as_str(), b.text.as_str(), b.pause_ms), (speaker, "Привет!", None));
            }
        }
        let mut empty = from_marked_text("x", "# Раз\n---\n# Два", "Н");
        assert!(empty.chapters.is_empty());
        ensure_first_block(&mut empty, "Н");
        assert_eq!(empty.blocks().count(), 1);
        assert!(empty.chapters[0].blocks[0].text.is_empty());
        assert!(chapters_from_text("\r\n ", "markers", "Н").is_empty());
    }

    #[test]
    fn subtitle_blocks_keep_source_spans_speakers_and_fit_after_reopening() {
        let long = "Длинное предложение. ".repeat(30);
        let source = format!(
            "1\r00:00:00,000 --> 00:00:02,125\rАнна: Да.\r \u{a0}\r\
             2\r00:00:00,000 --> 00:00:01,250\r[Борис] Да.\r\r\
             3\r00:00:01,000 --> 00:00:03,750\rАнна: Да.\r\r\
             4\r00:00:06,000 --> 00:00:07,000\rБез имени.\r\r\
             5\r00:00:07,500 --> 00:00:09,000\rБорис: Время: 12:00.\rАнна: Хорошо.\r\r\
             6\r00:00:10,000 --> 00:00:15,000\rАнна: {long}"
        );
        let cues = crate::text::subimport::parse(&source, "srt");
        let project = from_cues("x", &cues, "Н");
        let expected = [
            ("Анна", "Да.", 0.0, 2.125),
            ("Борис", "Да.", 0.0, 1.25),
            ("Анна", "Да.", 1.0, 3.75),
            ("Н", "Без имени.", 6.0, 7.0),
            ("Борис", "Время: 12:00. Анна: Хорошо.", 7.5, 9.0),
            ("Анна", long.trim(), 10.0, 15.0),
        ];
        let ids: Vec<_> = project.blocks().map(|b| b.id.as_str()).collect();
        assert!(ids.iter().all(|id| !id.is_empty()));
        assert_eq!(ids.iter().collect::<std::collections::HashSet<_>>().len(), expected.len());
        let saved = serde_json::to_vec(&project).unwrap();
        let reopened: SpeechProject = serde_json::from_slice(&saved).unwrap();
        assert!(reopened.settings.timeline);
        assert_eq!(reopened.blocks().count(), expected.len());
        let status = with_status(&reopened, &BTreeMap::new());
        for ((block, id), (speaker, text, start, end)) in reopened.blocks().zip(ids).zip(expected) {
            assert_eq!(block.id, id);
            assert_eq!((block.speaker.as_str(), block.text.as_str()), (speaker, text));
            assert_eq!((block.start, block.end), (Some(start), Some(end)));
            assert_eq!(status["status"][id]["fit"], fit_forecast(&reopened, block).unwrap());
        }
    }

    #[test]
    fn subtitle_metadata_wins_without_removing_conflicting_words() {
        for (ext, source) in [
            ("vtt", "WEBVTT\n\n00:00.000 --> 00:02.000\n<v.main Анна>[Борис] Привет, друг!</v>"),
            ("ass", "[Events]\nFormat: Start, End, Name, Actor, Text\nDialogue: 0:00:00.00,0:00:02.00,Анна,Иван,[Борис] Привет, друг!"),
            ("ssa", "[Events]\nFormat: Start, End, Actor, Text\nDialogue: 0:00:00.00,0:00:02.00,Анна,[Борис] Привет, друг!"),
        ] {
            let cues = crate::text::subimport::parse(source, ext);
            let project = from_cues("x", &cues, "Н");
            let block = project.blocks().next().unwrap();
            assert_eq!((block.speaker.as_str(), block.text.as_str()), ("Анна", "[Борис] Привет, друг!"));
        }
    }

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
    fn a_blank_line_split_still_gives_dialogue_lines_their_speakers() {
        // a turn per paragraph, as a screenplay writes it
        let text = "Анна: Привет.\n\nБорис: Здравствуй.\n\nАнна: Как дела?";
        let blocks: Vec<(String, String)> = from_blank_lines("b", text, "Н").blocks().map(|b| (b.speaker.clone(), b.text.clone())).collect();
        assert_eq!(
            blocks,
            vec![
                ("Анна".to_string(), "Привет.".to_string()),
                ("Борис".to_string(), "Здравствуй.".to_string()),
                ("Анна".to_string(), "Как дела?".to_string()),
            ]
        );
        // a prose paragraph between the turns stays one whole narrator block, and an unlabelled line continues its turn
        let text = "Анна: Привет.\n\nОписание сцены целиком одним куском.\n\nБорис: Здравствуй.\nИ ты?";
        let blocks: Vec<(String, String)> = from_blank_lines("b", text, "Н").blocks().map(|b| (b.speaker.clone(), b.text.clone())).collect();
        assert_eq!(
            blocks,
            vec![
                ("Анна".to_string(), "Привет.".to_string()),
                ("Н".to_string(), "Описание сцены целиком одним куском.".to_string()),
                ("Борис".to_string(), "Здравствуй. И ты?".to_string()),
            ]
        );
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
    fn a_scene_break_is_a_pause_not_a_block_to_voice() {
        let blocks = blocks_of("Первая сцена кончилась.\n\n* * *\n\nВторая началась.\n\n—\n\nИ кончилась.", "Р", None);
        let texts: Vec<&str> = blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(texts, ["Первая сцена кончилась.", "Вторая началась.", "И кончилась."]);
        assert_eq!(blocks[0].pause_ms, Some(SCENE_BREAK_MS));
        assert_eq!(blocks[1].pause_ms, Some(SCENE_BREAK_MS));
        assert_eq!(blocks[2].pause_ms, None);
        assert!(blocks_of("* * *\n\nНачало.", "Р", None).len() == 1, "a break before any block is the chapter's own pause");
        let old = Block { text: "* * *".into(), ..Default::default() };
        assert_eq!(status(&old, "k"), "skipped");
        assert_eq!(status(&Block { text: "1945".into(), ..Default::default() }, "k"), "pending", "a number is said");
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
        let mut b = Block { id: "b".into(), text: "Да".into(), ..Default::default() };
        assert_eq!(status(&b, "k1"), "pending");
        b.takes.push(Take { n: 1, key: "k1".into(), ..Default::default() });
        b.active = Some(1);
        assert_eq!(status(&b, "k1"), "ready");
        assert_eq!(status(&b, "k2"), "stale");
        b.error = Some(BlockError { key: "k2".into(), text: "x".into() });
        assert_eq!(status(&b, "k2"), "failed");
        b.error = Some(BlockError { key: "k1".into(), text: "the check heard other words".into() });
        assert_eq!(status(&b, "k1"), "failed", "a take the check turned down keeps the block from export");
        b.review = "approved".into();
        assert_eq!(status(&b, "k1"), "ready", "until the person approves it by ear");
        assert_eq!(status(&b, "k2"), "ready", "an approved take is kept when the text changed since: the reader approved it");
        b.error = Some(BlockError { key: "k2".into(), text: "the check heard other words".into() });
        assert_eq!(status(&b, "k2"), "ready", "the check that turned it down does not outrank the reader either");
        b.active = None;
        b.error = None;
        assert_eq!(status(&b, "k2"), "stale", "an approval without an active take does not make one");
        b.active = Some(1);
        b.hidden = true;
        assert_eq!(status(&b, "k2"), "skipped");
    }

    #[test]
    fn v1_bytes_and_v2_sampling_distinguish_only_effective_inputs() {
        let mut project = SpeechProject::default();
        let mut block = Block { text: "  Hello. ".into(), direction: " calm ".into(), ..Default::default() };
        let key = |project: &SpeechProject, b: &Block| {
            let engine = project.engine_of(b);
            let direct = synth_key(project, b, "voice", engine, 12.5, "");
            assert_eq!(direct, indexed_key(project, b, "voice", engine, 12.5, "", None));
            direct
        };
        let old = |project: &SpeechProject, b: &Block| indexed_key_v1(project, b, "voice", "higgs", 12.5, "", None);
        let legacy = blake3::hash(b"speech-key-v1\x1fHello.\x1fcalm\x1fvoice\x1fhiggs\x1f1.000|50|0.950|random|12.5\x1fauto\x1f");
        assert_eq!(old(&project, &block), legacy.to_hex()[..20]);
        let plain = key(&project, &block);
        assert_ne!(plain, old(&project, &block));
        for params in [
            Params { max_tokens: 512, ..Default::default() },
            Params { temperature: 1.0001, ..Default::default() },
            Params { top_p: 0.9501, ..Default::default() },
        ] {
            block.params = Some(params);
            assert_eq!(old(&project, &block), legacy.to_hex()[..20]);
            assert_ne!(key(&project, &block), plain);
        }
        block.params = None;
        block.pause_ms = Some(700);
        assert_eq!(key(&project, &block), plain);
        block.lang = "en".into();
        assert_ne!(key(&project, &block), plain);
        block.lang.clear();
        project.cast_params.insert(String::new(), Params { max_tokens: 256, ..Default::default() });
        assert_ne!(key(&project, &block), plain);
        block.params = Some(Params::default());
        assert_eq!(key(&project, &block), plain);
        block.params.as_mut().unwrap().max_tokens = 128;
        assert_ne!(key(&project, &block), plain);
        project.settings.one_voice = true;
        assert_eq!(key(&project, &block), plain);
    }

    #[test]
    fn block_seed_override_preserves_presence_and_requires_a_supported_base() {
        let dir = tempfile::tempdir().unwrap();
        let pid = new_id();
        let mut book = from_lines("Book", "Hello.", "Reader");
        book.settings.engine = "higgs".into();
        book.settings.params.seed = 81;
        let mut data = serde_json::to_value(&book.chapters[0].blocks[0]).unwrap();
        data["params"] = json!({"seed": 17, "seed_mode": "inc", "temperature": 0.7});
        for (value, expected) in [
            (None, 17), (Some(Value::Null), 81), (Some(json!(0)), 0),
            (Some(json!(2147483647)), 2147483647),
        ] {
            if let Some(value) = &value {
                data["seed_override"] = value.clone();
            }
            book.chapters[0].blocks[0] = serde_json::from_value(data.clone()).unwrap();
            crate::speech::save(dir.path(), &pid, &book).unwrap();
            let saved = crate::speech::load(dir.path(), &pid).unwrap();
            let b = &saved.chapters[0].blocks[0];
            assert_eq!(serde_json::to_value(b).unwrap().get("seed_override"), value.as_ref());
            assert_eq!(b.params.as_ref().unwrap().seed, 17);
            let params = saved.params_of(b);
            assert_eq!((params.seed, params.seed_mode.as_str(), params.temperature), (expected, "inc", 0.7));
        }
        for invalid in [json!(-1), json!(2147483648u64), json!(0.5), json!("1"), json!(true), json!({})] {
            data["seed_override"] = invalid;
            assert!(serde_json::from_value::<Block>(data.clone()).is_err());
        }
        let block = &mut book.chapters[0].blocks[0];
        block.engine = Some("google".into());
        assert!(crate::speech::save(dir.path(), &pid, &book).unwrap_err().contains("seed_override"));
        book.chapters[0].blocks[0].engine = None;
        book.chapters[0].blocks[0].params = None;
        crate::speech::save(dir.path(), &pid, &book).unwrap();
        let disk = std::fs::read(dir.path().join(pid).join("project.json")).unwrap();
        let saved: Value = serde_json::from_slice(&disk).unwrap();
        assert!(saved["chapters"][0]["blocks"][0].get("seed_override").is_none());
        assert_eq!(serde_json::from_value::<Block>(json!({"seed_override": 0})).unwrap().seed_override, None);
    }

    #[test]
    fn local_seed_modes_and_supertonic_request_controls_are_independent() {
        use crate::engines::supertonic;

        let mut project = SpeechProject::default();
        let block = Block { text: "Hello.".into(), ..Default::default() };
        for engine in ["higgs", supertonic::ENGINE, "google"] {
            project.settings.engine = engine.into();
            let key = |params: Params| {
                let b = Block { params: Some(params), ..block.clone() };
                let direct = synth_key(&project, &b, "base", engine, 12.0, "");
                assert_eq!(direct, indexed_key(&project, &b, "base", engine, 12.0, "", None));
                direct
            };
            let base = key(Params::default());
            for params in [
                Params { steps: supertonic::DEFAULT_STEPS + 1, ..Default::default() },
                Params { speed: supertonic::DEFAULT_SPEED + 0.0001, ..Default::default() },
            ] {
                assert_eq!(key(params) != base, engine == supertonic::ENGINE);
            }
            for params in [
                Params { top_k: 20, ..Default::default() },
                Params { max_tokens: 512, ..Default::default() },
            ] {
                assert_eq!(key(params) != base, engine == "higgs");
            }
            let mut modes = std::collections::HashSet::new();
            for mode in ["fixed", "inc", "dec", "random"] {
                let seeded = |seed| key(Params { seed_mode: mode.into(), seed, ..Default::default() });
                modes.insert(seeded(42));
                assert_eq!(seeded(42) != seeded(43), mode != "random" && engine != "google");
            }
            assert_eq!(modes.len(), if engine == "google" { 1 } else { 4 });
        }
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

    #[test]
    fn a_replaced_text_is_split_by_the_asked_mode() {
        let text = "Первый абзац.\n\nВторой абзац.";
        assert_eq!(chapters_from_text(text, "paragraphs", "Н").first().map_or(0, |c| c.blocks.len()), 2);
        assert_eq!(chapters_from_text(text, "blank", "Н").first().map_or(0, |c| c.blocks.len()), 2);
        assert_eq!(chapters_from_text("Один\nДва", "lines", "Н").first().map_or(0, |c| c.blocks.len()), 2);
        assert!(chapters_from_text("   ", "paragraphs", "Н").is_empty(), "an empty text clears the project");
        assert_eq!(chapters_from_text(text, "paragraphs", "Н").len(), 1, "one chapter, as the replacing text gives");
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
    fn an_old_project_without_autoplay_keeps_it_off() {
        let json = r#"{"kind":"speech","version":1,"name":"Book","created":0,"settings":{},"chapters":[]}"#;
        let project: SpeechProject = serde_json::from_str(json).unwrap();
        assert!(!project.settings.autoplay, "a project saved before the setting existed does not start playing");
    }

    #[test]
    fn own_fragment_failed_check_requires_exact_active_approval_and_keeps_guards() {
        let mut project = from_text("t", "Hello.", "Narrator");
        let block = &mut project.chapters[0].blocks[0];
        let failed = || crate::audio::qc::Check { passed: false, text_checked: true, ..Default::default() };
        let text = block.text.clone();
        block.takes = vec![
            Take {
                n: 1, key: "current".into(), source: "own-fragment".into(),
                text: text.clone(), qc: Some(failed()), ..Default::default()
            },
            Take {
                n: 2, key: "current".into(), source: "own-fragment".into(),
                text, qc: Some(failed()), ..Default::default()
            },
        ];
        block.active = Some(1);

        let block = &project.chapters[0].blocks[0];
        assert_eq!(status_for(&project, block, "current"), "failed");
        assert_eq!(status(block, "current"), "failed");

        let block = &mut project.chapters[0].blocks[0];
        block.review = "approved".into();
        block.approved_take = Some(1);
        block.approved_take_inferred = false;
        let block = &project.chapters[0].blocks[0];
        assert!(active_approved(block));
        assert_eq!(status_for(&project, block, "current"), "ready");

        let before = project.clone();
        project.chapters[0].blocks[0].active = Some(2);
        reset_moved_checks(&mut project, &before);
        let block = &project.chapters[0].blocks[0];
        assert_eq!(block.approved_take, Some(1));
        assert!(!active_approved(block));
        assert_eq!(status_for(&project, block, "current"), "failed");

        let before = project.clone();
        project.chapters[0].blocks[0].review = "fix".into();
        reset_moved_checks(&mut project, &before);
        let block = &project.chapters[0].blocks[0];
        assert_eq!((block.approved_take, block.approved_take_inferred), (None, false));
        assert!(!active_approved(block));
        assert_eq!(status_for(&project, block, "current"), "failed");

        let block = &mut project.chapters[0].blocks[0];
        block.active = Some(1);
        block.review = "approved".into();
        block.approved_take = Some(1);
        block.approved_take_inferred = false;
        block.takes[0].pending_recording = Some("recording-digest".into());
        let block = &project.chapters[0].blocks[0];
        assert_eq!(status_for(&project, block, "current"), "pending");

        let block = &mut project.chapters[0].blocks[0];
        block.takes[0].pending_recording = None;
        block.review.clear();
        block.approved_take = None;
        block.takes[0].key = "previous".into();
        let block = &project.chapters[0].blocks[0];
        assert_eq!(status_for(&project, block, "current"), "stale");
    }

    #[test]
    fn block_chars_accepts_only_positive_usize_integers() {
        assert_eq!(parse_block_chars(None), Ok(None));
        assert_eq!(parse_block_chars(Some(&Value::Null)), Ok(None));
        assert_eq!(parse_block_chars(Some(&json!(1))), Ok(Some(1)));
        assert_eq!(parse_block_chars(Some(&json!(usize::MAX))), Ok(Some(usize::MAX)));
        for bad in [json!(0), json!(-1), json!(1.5), json!("100"), json!(true), json!([])] {
            let error = parse_block_chars(Some(&bad)).unwrap_err();
            assert!(error.contains("block_chars"), "{bad}: {error}");
        }
        let overflow: Value = serde_json::from_str("18446744073709551616").unwrap();
        assert!(parse_block_chars(Some(&overflow)).is_err());
    }

    #[test]
    fn paragraph_target_counts_scalars_and_keeps_atomic_remarks_and_tokens() {
        let exact = from_text_with_limit("e", "😀a😀", "Н", 3);
        assert_eq!(exact.blocks().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["😀a😀"]);
        let over = from_text_with_limit("e", "😀a😀", "Н", 2);
        assert_eq!(over.blocks().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["😀a😀"]);
        assert_eq!(block_chars_summary(over.blocks(), 2), BlockCharsSummary { limit: 2, max: 3, over: 1 });

        let cjk = from_text_with_limit("c", "第一句。第二句。第三句。", "Н", 5);
        assert_eq!(cjk.blocks().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["第一句。", "第二句。", "第三句。"]);
        let cjk_exact = from_text_with_limit("c", "第一句。第二句。", "Н", 8);
        assert_eq!(cjk_exact.blocks().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["第一句。第二句。"]);

        let words = from_text_with_limit("w", "Один два три четыре пять.", "Н", 10);
        assert_eq!(words.blocks().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["Один два", "три четыре", "пять."]);

        let long = from_text_with_limit("l", "коротко Сверхдлинноеслово конец.", "Н", 8);
        assert_eq!(long.blocks().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["коротко", "Сверхдлинноеслово", "конец."]);

        let remark = from_text_with_limit("r", "Начало (ремарка с несколькими словами) конец.", "Н", 10);
        let remark_texts: Vec<_> = remark.blocks().map(|b| b.text.as_str()).collect();
        assert!(remark_texts.contains(&"(ремарка с несколькими словами)"), "{remark_texts:?}");
        assert!(remark_texts.iter().all(|text| !text.contains("(ремарка") || *text == "(ремарка с несколькими словами)"));

        let lead = from_text_with_limit("p", "— Очень длинное предложение.", "Н", 10);
        assert!(lead.blocks().next().unwrap().text.starts_with("— "));

        let marked = from_text_with_limit("m", "Привет [pause 2s] мир. з+амок.", "Н", 8);
        let marked_texts: Vec<_> = marked.blocks().map(|b| b.text.as_str()).collect();
        assert_eq!(marked_texts.join(" "), "Привет [pause 2s] мир. з+амок.");
        assert!(marked_texts.iter().any(|text| text.contains("[pause 2s]")), "{marked_texts:?}");
        let paused = from_text_with_limit("p2", "Привет. [pause 2s] мир.", "Н", 8);
        assert_eq!(paused.blocks().map(|b| b.text.as_str()).collect::<Vec<_>>().join(" "), "Привет. [pause 2s] мир.");
    }

    #[test]
    fn a_continuation_is_joined_before_the_utterance_is_split() {
        let project = from_text_with_limit("d", "Анна: Первая строка\nпродолжение этой же реплики.\nБорис: Коротко.", "Н", 14);
        let blocks = &project.chapters[0].blocks;
        assert_eq!(blocks.last().unwrap().text, "Коротко.");
        assert!(blocks[..blocks.len() - 1].iter().all(|b| b.speaker == "Анна"));
        assert!(blocks.len() > 2, "the joined line is split after continuation is attached");
        let joined = blocks[..blocks.len() - 1].iter().map(|b| b.text.as_str()).collect::<Vec<_>>().join(" ");
        assert_eq!(joined, "Первая строка продолжение этой же реплики.");
    }

    #[test]
    fn the_default_and_explicit_default_targets_match_and_other_splits_stay_whole() {
        let text = "Длинное предложение для проверки. ".repeat(30);
        let plain = from_text("d", &text, "Н");
        let explicit = from_text_with_limit("d", &text, "Н", BLOCK_CHARS);
        assert_eq!(plain.blocks().map(|b| b.text.as_str()).collect::<Vec<_>>(), explicit.blocks().map(|b| b.text.as_str()).collect::<Vec<_>>());

        let long = "Слово ".repeat(40);
        let files = vec![("one.txt".to_string(), long.clone()), ("two.txt".to_string(), "Коротко.".to_string())];
        let blank = from_files_split_with_limit("b", &files, "Н", "blank", 5);
        assert_eq!(blank.chapters[0].blocks.len(), 1);
        assert_eq!(blank.chapters[0].blocks[0].text, long.trim());
        let lines = from_files_split_with_limit("b", &files, "Н", "lines", 5);
        assert_eq!(lines.chapters[0].blocks.len(), 1);

        let crlf = "Анна: Первая строка.\r\nпродолжение.\r\n\r\nВторой\u{a0}абзац.";
        let from_crlf = from_text_with_limit("n", crlf, "Н", 100);
        let from_lf = from_text_with_limit("n", &crlf.replace("\r\n", "\n"), "Н", 100);
        assert_eq!(from_crlf.blocks().map(|b| (b.speaker.as_str(), b.text.as_str())).collect::<Vec<_>>(),
            from_lf.blocks().map(|b| (b.speaker.as_str(), b.text.as_str())).collect::<Vec<_>>());
    }
}
