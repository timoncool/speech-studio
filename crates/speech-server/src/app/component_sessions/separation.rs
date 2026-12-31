use super::*;

#[cfg(unix)]
impl Receipt {
    pub(super) fn program(&self) -> Option<&str> {
        if let Some(binding) = &self.binding {
            return binding.logical.starts_with("tools/").then_some(&binding.member);
        }
        let build = dub_sep::asset::Build::ALL.into_iter().find(|b| b.component() == self.unit)?;
        let folder = build.engine()?.archive.rsplit_once('/')?.0;
        self.files.iter().find(|m| m.path == format!("{folder}/{}", dub_sep::ENGINE_CLI_FILE))
            .map(|m| m.path.as_str())
    }
}

impl Lease {
    pub(crate) fn separation_files(&self, unit: &str, directory: &str)
        -> Result<Vec<(String, speech_setup::FileIdentity)>>
    {
        let receipt = &self.receipt;
        ensure!(receipt.unit == unit && receipt.units.len() == 1 && !receipt.files.is_empty(),
            "unexpected_dependencies");
        let mut files = Vec::new();
        for member in &receipt.files {
            ensure!(Path::new(&member.path).parent() == Some(Path::new(directory)), "invalid_member");
            let file = std::fs::File::open(self.lookup(&member.path)?)?;
            files.push((member.path.clone(), speech_setup::opened_identity(&file)?));
        }
        // acquire can return a lease cached earlier in this job.
        self.owner.verify_members(receipt, true)?;
        Ok(files)
    }
}
