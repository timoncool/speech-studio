use super::*;
use crate::performance::{alignment::Alignment, prosody_qc::SourcePause, types::{LineReviewEvidence, TextRevision}};
use crate::speech::{jobs::acting::target_rhythm::{self, Pending}, SpeechProject};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RequestBody {
    pub request_id: String,
    pub review_id: String,
    source_after: u32,
    operation: Operation,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Operation {
    Propose { block_id: String, reading: TextRevision, target_after: u32 },
    Render { candidate: Candidate, confirmed: plans::Confirmations, losses: Vec<String>, target_after: u32 },
}

impl RequestBody {
    pub(super) fn renders(&self) -> bool {
        matches!(self.operation, Operation::Render { .. })
    }

    pub(super) fn process(
        self, state: &AppState, headers: &HeaderMap, access: &Access, book: &SpeechProject, review: &Review,
        sample: &PerformanceSample, evidence: &LineReviewEvidence, target: engine::Target,
    ) -> Result<(Response, Option<Pending>), String> {
        let source = SourcePause::verified(evidence, &review.context, self.source_after,
            &target.preview.mapped.source, &target.permitted)?;
        let paths = api::paths(state);
        let context = &review.context;
        match self.operation {
            Operation::Propose { block_id, reading, target_after } => {
                let (next, rows, allowed) = plans::line_inputs(&paths, book, &block_id, context.language_plan_rev)
                    .map_err(|_| "line_mismatch")?;
                let block = book.blocks().find(|b| b.id == block_id && !b.hidden).ok_or("line_mismatch")?;
                let binding = acting::context(book, block, &rows)?.binding;
                let language = binding.language_plan.as_ref().ok_or("line_mismatch")?;
                let mapped = &next.mapped;
                if next.reading.selected != reading || reading.digest == context.selected.digest {
                    return Err("line_mismatch".into());
                }
                let alignment = Alignment {
                    reading: &next.reading, plan: language, map: &mapped.map, source: &mapped.source,
                    normalized: &mapped.normalized, stressed: &mapped.stressed, engine: &mapped.engine_text,
                };
                let class = source.propose(&alignment, target_after, &allowed)?;
                let reply = json!({"block_id":block_id,"reading":reading,"target_after":target_after,
                    "class":class,"saved":false});
                Ok((Json(reply).into_response(), None))
            }
            Operation::Render { candidate, confirmed, losses, target_after } => {
                let block = book.blocks().find(|b| b.id == context.block_id).ok_or("request_conflict")?;
                if !confirmed.language || !confirmed.reading || !confirmed.protected
                    && (block.approved_take.is_some() || block.pinned.is_some() || block.review == "approved")
                {
                    return Err("confirmation_required".into());
                }
                if !review.reopened || sample.storage != Storage::Project || self.source_after != target_after {
                    return Err("line_mismatch".into());
                }
                let (request, preview) = review.plan.as_ref().ok_or("request_conflict")?;
                if request != &candidate.request_id || losses != preview.losses {
                    return Err("request_conflict".into());
                }
                let permitted = target.permitted.clone();
                let (plan, inputs, rows) = target.plan(&paths, book, &candidate, &review.voice, sample,
                    context, evidence, review.focus.as_ref().map(|click| &click.focus))?;
                if &plan != preview { return Err("request_conflict".into()); }
                let render = target_rhythm::render(inputs, plan, rows, source, permitted, context,
                    state.clone(), headers.clone(), access.clone())?;
                Ok((StatusCode::NO_CONTENT.into_response(), Some(render)))
            }
        }
    }
}

pub(super) async fn enqueue(
    state: AppState, headers: HeaderMap, owner: Owner, nonce: Uuid, block: String, revision: u64,
    ticket: Ticket, action: Action,
) -> Result<Response, Response> {
    let work = state.clone();
    let pid = owner.pid.clone();
    let (send, receive) = tokio::sync::oneshot::channel();
    let private = state.acting_leases.auditions.private_jobs();
    let mut ids = private.lock().await;
    let job = state.jobs.enqueue(crate::jobs::JobMeta::probe(Some(&owner.pid)), Box::new(move |_| {
        let result = execute(&work, &headers, &pid, &block, nonce, revision, Some(&ticket), action,
            || send.is_closed(), engine::recognize);
        send.send(result).map_err(|_| crate::jobs::CANCELLED.to_string())?;
        Ok(Value::Null)
    })).await.map_err(|_| line_error("request_conflict"))?;
    ids.insert(job.clone());
    drop(ids);
    let result = receive.await;
    if state.jobs.wait(&job, 1).await.is_some_and(|j| matches!(j["status"].as_str(),
        Some("done" | "error" | "cancelled")))
    {
        state.jobs.remove(&job).await;
    }
    private.lock().await.remove(&job);
    state.acting_leases.verify(&owner, nonce)?;
    let response = result.map_err(|_| line_error("acting_unavailable"))?.map_err(|e| line_error(&e))?;
    if app::project_revision_at(&state.workspace.join(&owner.pid)).map_err(|_| changed())?
        != revision.checked_add(1).ok_or_else(changed)?
    {
        return Err(changed());
    }
    Ok(response)
}
