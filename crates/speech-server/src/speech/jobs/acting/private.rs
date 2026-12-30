pub(in crate::speech) fn session_line(
    inputs: Inputs, plan: pt::PerformancePlan, rows: Vec<Row>, sample: pt::PerformanceSample,
    state: crate::AppState, headers: HeaderMap, access: Access,
) -> Result<Vec<u8>, String> {
    if !crate::jobs::current().is_some_and(|job| job.probe)
        || inputs.candidate.performance.variant != "line" || inputs.candidate.performance.budget != 1
        || plan.route != pt::Route::TtsLine || !plan.commands.is_empty() || plan.conversion.is_some()
        || sample.storage != pt::Storage::Session || sample.purpose != pt::Purpose::Line
    {
        return Err("line_mismatch".into());
    }
    inputs.check_plan(&inputs.paths, &plan, &rows).map_err(|_| "request_conflict")?;
    let keys = compile::keys(&plan, &inputs.render_base, Some(&compile::Applied {
        artifacts: inputs.artifacts.iter().map(|(k,v)| (k.as_str(), v.as_str())).collect(),
        audio: BTreeMap::new(), seed: Some(inputs.seed), fit_multiplier: None,
    })).map_err(|_| "line_mismatch")?;
    let recognition = recognition::CheckModel::selected(&inputs.paths.repo_root, &inputs.paths.models_root)?;
    recognition.supports(&inputs.snapshot.language_plan.speech_lang.effective, true)?;
    let attempt = Attempt { inputs, plan, rows, keys, state, headers, access, recognition, session_line: Some(sample) };
    let book = attempt.current()?;
    let input = &attempt.inputs;
    let id = &input.snapshot.block_id;
    let block = book.blocks().find(|b| b.id == *id).ok_or("request_conflict")?;
    let scope = Scope {
        ids: Some(vec![id.clone()]), force: true, seed: Some(input.seed),
        selection: Some(input.selection.clone()), ..Default::default()
    };
    let (samples, mut take) = with_dispatch(&input.paths, &input.snapshot.project_id, Some(&scope),
        || attempt.render(&book, block))?;
    let _checked = attempt.check(&book, block, &mut take, &samples)?;
    attempt.current()?;
    Ok(wavio::encode_wav(&samples, SR as i32, 1))
}
