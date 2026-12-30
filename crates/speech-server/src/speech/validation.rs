use super::project::{EngineRule, SpeechProject, ValidationRules};

pub(crate) fn validate(project: &SpeechProject) -> Result<(), String> {
    validate_book(project)?;
    project.validate_performance()
}

pub(super) fn validate_book(project: &SpeechProject) -> Result<(), String> {
    super::drama_ipa::validate(project)?;
    if let Some(notes) = &project.ipa_annotations {
        notes.check_document(project)?;
    }
    let engines: Vec<_> = crate::engines::all()
        .into_iter()
        .map(|e| EngineRule {
            id: e.id,
            cloud: crate::engines::is_cloud(e.id),
        })
        .collect();
    project.validate_book(&ValidationRules {
        engines: &engines,
        genders: &crate::voices::GENDERS,
        ages: &crate::voices::AGES,
    })
}
