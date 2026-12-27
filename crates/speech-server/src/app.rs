mod acting_settings;
mod audio_tools;
mod chat;
mod chat_api;
mod cloud;
mod cloud_api;
mod cloud_tts;
mod context;
mod credential_migration;
pub mod diagnostics;
mod endpoints;
mod events;
mod google_speech;
mod guard;
mod hub;
mod journal;
mod listening;
mod listening_to_speech;
mod listening_voices;
mod llm_provider;
mod localize;
mod openai_api;
mod revisions;
mod secrets_api;
pub mod service;
mod spa;
mod speaker_profiles;
mod spending;
mod studio_settings;
mod text_api;
mod timings;
mod tools;
mod url_api;
mod url_import;
mod voice_rename;

mod asr;
mod downloads;
mod engine_setup;
#[cfg(test)]
mod project_primitives_tests;
#[cfg(test)]
mod project_storage_tests;

mod bootstrap;
mod capabilities_api;
mod catalogue;
mod files;
mod jobs_api;
mod record_api;
mod router;
mod runtime;
mod setup_api;
mod state;
mod ui_api;
pub use bootstrap::{serve, serve_blocking, start_embedded};
pub(crate) use files::{file_revealer, open_folder, reveal_in_explorer, serve_file_range};
#[cfg(test)]
pub(crate) use files::REVEAL_SPAWN;
pub(crate) use jobs_api::enqueue_error;
pub fn build_router(state: AppState) -> axum::Router {
    let roots = std::sync::Arc::new((state.repo_root.clone(), state.models_root.clone()));
    let _ = TOOL_ROOTS.set(roots.clone());
    crate::engines::tts_host::register_profile(&roots);
    router::build_router(state).layer(axum::middleware::from_fn(
        move |request: axum::extract::Request, next: axum::middleware::Next| {
            let roots = roots.clone();
            async move {
                if request.method() != axum::http::Method::POST {
                    return next.run(request).await;
                }
                let design = (request.uri().path() == "/voices/design").then_some(roots);
                submission_scope(design, next.run(request)).await
            }
        },
    ))
}
pub use runtime::{apply_gpu_choice, augment_path_for_tools, ensure_library_path, init_proxy_route, prepare_service, set_ort_dylib_env};
pub(crate) use runtime::{models_root, ort_session, point_ort};
pub use state::AppState;

pub(crate) use downloads::Downloads;
pub use hub::flush_on_exit as flush_hub_on_exit;
pub(crate) use hub::worked as hub_worked;
pub(crate) use url_import::Fetches;

mod http;
pub(crate) use http::{joined, refuse};

#[cfg(test)]
pub(crate) use context::RequestContext;
pub(crate) use context::{carry, current_actor};

type SubmissionRoots = std::sync::Arc<(std::path::PathBuf, std::path::PathBuf)>;
// tools::install retains the first in-process API router for the lifetime of the service.
static TOOL_ROOTS: std::sync::OnceLock<SubmissionRoots> = std::sync::OnceLock::new();
type SubmittedPlans = Result<Vec<SynthesisPlan>, String>;

tokio::task_local! {
    static SUBMISSION: (Option<SubmissionRoots>, std::cell::RefCell<Option<Vec<SynthesisPlan>>>);
    static JOB_PLANS: std::cell::RefCell<Option<SubmittedPlans>>;
    static TOOL_DESIGN: std::cell::RefCell<Option<SubmittedPlans>>;
}

pub(crate) async fn submission_scope<T>(design: Option<SubmissionRoots>, work: impl std::future::Future<Output = T>) -> T {
    SUBMISSION.scope((design, Default::default()), work).await
}

pub(crate) fn remember_submission(plans: Vec<SynthesisPlan>) {
    let _ = SUBMISSION.try_with(|(_, slot)| slot.replace(Some(plans)));
}

pub(crate) fn remember_blocks(assignments: &std::collections::BTreeMap<String, String>) {
    let _ = SUBMISSION.try_with(|(_, slot)| {
        if let Some(plans) = slot.borrow_mut().as_mut() {
            for plan in plans {
                plan.submitted_blocks = assignments.iter().filter(|(_, key)| **key == plan.key)
                    .map(|(id, _)| id.clone()).collect();
            }
        }
    });
}

pub(crate) fn take_design_submission() -> Option<SubmittedPlans> {
    TOOL_DESIGN.try_with(|slot| slot.take()).ok().flatten().or_else(take_submission)
}

fn design_target(roots: &SubmissionRoots) -> SubmittedPlans {
    let quant = crate::engines::models::qwen_quant(&roots.1);
    SynthesisPlan::targets(&roots.0, &roots.1, &[format!("qwen-design:{quant}")])
}

pub(crate) fn take_submission() -> Option<SubmittedPlans> {
    JOB_PLANS.try_with(|slot| slot.take()).ok().flatten()
}

pub(crate) fn carry_job<A, R>(work: impl FnOnce(A) -> R + Send + 'static) -> impl FnOnce(A) -> R + Send + 'static {
    // Capture only when the handler actually submits a job, after request validation.
    // Each closure owns its snapshot, even for identical concurrent requests.
    let plans = SUBMISSION.try_with(|(design, speech)| {
        if let Some(roots) = design {
            Some(design_target(roots))
        } else {
            speech.take().map(Ok)
        }
    }).ok().flatten();
    let tool_design = if plans.is_none() && current_actor() == "agent" {
        TOOL_ROOTS.get().map(design_target)
    } else {
        None
    };
    let job = context::carry_job(work);
    move |argument| JOB_PLANS.sync_scope(std::cell::RefCell::new(plans), ||
        TOOL_DESIGN.sync_scope(std::cell::RefCell::new(tool_design), || job(argument)))
}

pub(crate) use events::publish;
#[cfg(test)]
pub(crate) use events::subscribe as subscribe_project_events;

#[cfg(test)]
pub(crate) use revisions::revision;
pub(crate) use revisions::{save_with_revision, PROJECT_CHANGED};

pub(crate) fn project_revision_at(dir: &std::path::Path) -> Result<u64, String> {
    revisions::revision_at(dir)
}

pub(crate) fn with_exact_project_revision<T>(expected: u64, work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    context::RequestContext::with_exact_revision(expected, work)
}

pub(crate) use localize::Localize;

pub(crate) use timings::{arrived, note, recent_timings, since_arrival};

#[cfg(test)]
pub(crate) use engine_setup::{remove_components, setup_status};
pub(crate) use engine_setup::{check_requirements, Readiness, SynthesisPlan};
pub(crate) use engine_setup::{ensure_components, ensure_job_components, ensure_llm_components};

pub(crate) use listening::{paths as listening_paths, watch_dependencies};

pub(crate) use listening_to_speech::convert as convert_listening_to_speech;

pub(crate) use listening_voices::extract as extract_listening_voices;
pub(crate) use voice_rename::rename_voice;

pub(crate) mod recognition {
    pub(crate) use super::asr::{parse_reference_asr, reference_asr_options, reference_language, transcribe_reference};
    #[cfg(test)]
    pub(crate) use super::asr::choice;
    pub(crate) use super::asr::{choice_of, ensure, missing_parts, second_opinion, spoken_language, transcribe, transcribe_many, Heard};
    pub(crate) use super::asr::{CheckModel, BATCH_FILES, BATCH_SECONDS};
}

pub(crate) mod profiles {
    pub(crate) use super::speaker_profiles::{matches, remember, Paths};
}

pub(crate) mod remote {
    pub(crate) use super::cloud::{speak, transcribe, Run};
}

pub(crate) mod costs {
    pub(crate) use super::spending::{check_limit, record, Spent};
}

pub(crate) mod google {
    pub(crate) use super::google_speech::{phrase, prefetch, report, setup, Want};
}

pub(crate) mod llm {
    pub(crate) use super::llm_provider::{open, LlmMode, LlmOpen, LlmProvider};
}

pub(crate) mod voice_synthesis {
    pub(crate) use super::cloud_tts::{model_and_voice, synth};
}

pub(crate) mod agent {
    pub(crate) use super::tools::{
        annotations, app_version, by_agent, cut, guides, name_agent, resource, run_for_agent, seen, tools, Answer, LANGUAGES_URI, LIMIT,
        SKILL, SKILL_URI,
    };
    #[cfg(test)]
    pub(crate) use super::tools::{chat_call, chat_tools};
}
