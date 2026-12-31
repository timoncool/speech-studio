mod acx;
mod acting;
pub(crate) mod acting_api;
mod api;
pub(crate) mod archive_import;
mod auto_cast;
mod bench;
mod book_import;
pub(crate) mod book_operations;
mod book_rebuild;
mod corpus;
mod creation;
mod director;
mod director_annotations;
mod director_api;
mod director_baseline;
mod director_review;
pub(crate) mod drama_ipa;
mod drama_ipa_provenance;
mod drama_ipa_receipt;
mod review_montage {
    include!("speech/review_montage.rs");

    impl Row {
        pub(super) fn rendered_end(&self) -> usize {
            self.at + self.len
        }
    }
}
#[cfg(test)]
mod drama_remarks_tests;
mod duplicate;
pub(crate) mod duplex;
mod floor;
mod ipa_annotations;
pub(crate) use ipa_annotations::dictionary_download;
mod jobs;
mod live;
mod metrics;
mod package;
mod preparation;
mod stress_audition;
pub(crate) use stress_audition::agent as pronunciation;
mod project;
mod read_along;
mod roles;
mod say;
pub(crate) use say::archive::retention::run as live_retention;
mod take_fix;
mod text;
mod tracks;

pub(crate) use creation::from_transcript;
pub(crate) use jobs::{rename_voice, SpeechPaths};
pub(crate) use preparation::{dictionary_counts, prepare_text, unknown_words, PrepareText};

mod naming;
mod storage;
mod validation;
pub(crate) use crate::platform::workspace::project_file as project_path;
pub(crate) use project::{SpeechProject, KIND};
pub(crate) use preparation::voice_tag;
pub(crate) use live::{playback_level, rms};
pub(crate) use say::is_echo;
pub(crate) use storage::{attach_dictionary, edit, load, save};
pub(crate) use validation::validate;

#[cfg(test)]
pub(crate) use floor::TEST_SLOT as FLOOR_SLOT;
#[cfg(test)]
pub(crate) use live::{level_for_test, unduck_for_test};
#[cfg(test)]
pub(crate) use project::{from_cues, from_text};

pub(crate) use director::{casting_rules, podcast_rules};

pub(crate) mod http {
    pub(crate) use super::api::{stress_words, stress_preview};
    pub(crate) use super::stress_audition::{Plans, stress_action, personal};
    pub(crate) use super::duplicate::duplicate_blocks;
    pub(crate) use super::api::{ipa_get, ipa_post, ipa_suggestions};
    pub(crate) use super::api::{
        ab, auto_cast, book_chapter, book_preview, cancel_book_import, check, create, delete, direct_speech, engines, export, export_check, export_file,
        export_reveal, export_save_as, exports_list, exports_to_folder, fix, fragment, from_book, from_subtitles, get, google_report, history,
        import_package, lint, list, media_file, media_peaks, music_studios, own_ref, package, put, quality, queue, queue_clear,
        queue_remove, renders, replace_text, restore, save_export, stress, synth, tags, take_file, take_peaks, timeline, tracks_import, tracks_music,
        tracks_upload, try_file, try_rule,
    };
    pub(crate) mod director {
        pub(crate) use super::super::director_annotations::{annotations, save_annotation, delete_annotation, decision};
        pub(crate) use super::super::director_api::{cast, enrich, extend, podcast};
        pub(crate) use super::super::director_baseline::{baselines, create_baseline, replace_baseline, compare_baseline};
        pub(crate) use super::super::director_review::{review, previews, preview_audio};
        pub(crate) use super::super::director_review::compare::{pronunciation, candidate, compare, compare_decision};
    }
}

pub(crate) mod talk {
    pub(crate) use super::say::{
        guard_mic, listen_mute, listen_next, listen_start, listen_stop, listen_text, mic_state_route, start, state, stop, stop_all, text,
        voice_get, voice_set,
    };
    pub(crate) use super::say::archive::{archive_lease, archive_policy_get, archive_policy_put, archive_promote};
    pub(crate) use super::floor::{say_continue, voice_floor};
    pub(crate) use super::metrics::{lines as listen_lines, metrics as listen_metrics};
    pub(crate) use super::bench::route as bench;
    pub(crate) use super::roles::{role_review, role_set, roles};
}

pub(crate) use roles::playing as role_playing;

pub use bench::live_bench;

pub(crate) mod floor_settings {
    pub(crate) use super::floor::{guard, is_value, turn, turn_threshold, with_defaults, Guard, Turn, TURN_THRESHOLD_KEY};
}

pub(crate) mod stream {
    pub(crate) use super::live::{events, Phrase};
}

mod synthesis;
