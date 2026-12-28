use super::*;

impl MoveWriter {
    pub fn generation_source(data: &Path, models: &Path, rel: &str) -> std::io::Result<PathBuf> {
        Roots::new(data, models).checked(rel)
    }

    pub fn publish_generation(
        data: &Path, models: &Path, expected: Option<&[u8]>, index: &[u8],
        copies: &[(PathBuf, PathBuf, String)], receipts: &[(PathBuf, Vec<u8>)],
        verify: impl FnOnce() -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        Self::commit_generation(data, models, expected, index, copies, receipts, None,
            |path| sha256_file(path, &|| false), verify)
    }

    pub fn import_generation(
        data: &Path, models: &Path, folder: &Path, expected: Option<&[u8]>, index: &[u8],
        copies: &[(PathBuf, PathBuf, String)], receipts: &[(PathBuf, Vec<u8>)],
        verify: impl FnOnce() -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        Self::commit_generation(data, models, expected, index, copies, receipts, Some(folder),
            |path| sha256_file(path, &|| false), verify)
    }
}

pub struct TransferPlan {
    roots: Roots,
    all: Vec<Component>,
    ids: Vec<String>,
    addresses: Vec<(&'static str, &'static str)>,
    pins: Vec<&'static FileSpec>,
    reservation: Mutex<Option<transaction::Transaction>>,
}

impl TransferPlan {
    pub fn full(data: &Path, models: &Path, all: Vec<Component>, ids: &[String]) -> Result<Self, DlError> {
        Self::build(data, models, all, ids, &[])
    }

    pub fn addressed(data: &Path, models: &Path, all: Vec<Component>, parts: &[(&str, &str)]) -> Result<Self, DlError> {
        let ids: Vec<_> = parts.iter().map(|(id, _)| id.to_string()).collect();
        Self::build(data, models, all, &ids, parts)
    }

    fn build(data: &Path, models: &Path, all: Vec<Component>, ids: &[String], parts: &[(&str, &str)]) -> Result<Self, DlError> {
        let roots = Roots::new(data, models).absolute()?;
        let mut addresses = Vec::new();
        for (index, id) in ids.iter().enumerate() {
            let mut matches = all.iter().filter(|c| c.id == id);
            let c = matches.next().ok_or_else(|| DlError::new("unknown_component", id.clone()))?;
            if id.is_empty() || matches.next().is_some() || c.delivery != Delivery::Download || c.files.is_empty() {
                return Err(DlError::new("invalid_installation", id.clone()));
            }
            if let Some(&(_, rel)) = parts.get(index) {
                let mut matching = c.files.iter().filter(|f| f.dest_rel == rel);
                let f = matching.next().ok_or_else(|| DlError::new("invalid_installation", id.clone()))?;
                if matching.next().is_some() {
                    return Err(DlError::new("invalid_installation", id.clone()));
                }
                addresses.push((c.id, f.dest_rel));
            }
        }
        let selected = installation::selection(&all, ids);
        if selected.is_empty() {
            return Err(DlError::new("nothing_to_download", t!("downloads-nothing-to-download")));
        }
        let ids = selected.iter().map(|c| c.id.to_string()).collect();
        let (files, _) = installation::plan(&roots, &selected, &addresses, &mut installation::Names::default())?;
        let pins: Vec<_> = files.into_iter().map(|p| p.f).collect();
        for pin in &pins {
            if pin.url.trim().is_empty() || pin.size == 0 || pin.sha256.len() != 64
                || !pin.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(DlError::new("invalid_installation", pin.dest_rel));
            }
        }
        Ok(Self { roots, all, ids, addresses, pins, reservation: Mutex::new(None) })
    }

    pub fn ids(&self) -> &[String] { &self.ids }
    pub fn pins(&self) -> &[&'static FileSpec] { &self.pins }
    pub fn bytes(&self) -> u64 { self.pins.iter().map(|f| f.size).fold(0, u64::saturating_add) }
    pub fn components(&self) -> &[Component] { &self.all }
    pub fn earlier(&self, c: &Component) -> bool { earlier_in(&self.roots, c) }
    pub fn status(&self, c: &Component) -> ComponentStatus {
        status_at(&self.roots.data, &self.roots.models, c)
    }
    pub fn intact(&self, cancel: &dyn Fn() -> bool) -> Result<bool, DlError> {
        let selected = installation::selection(&self.all, &self.ids);
        installation::intact(&self.roots, &selected, &self.addresses, cancel)
    }

    /// Admission and execution must inspect the same installation.
    pub fn reserve(&self) -> Result<(), DlError> {
        let mut slot = lock(&self.reservation);
        *slot = Some(transaction::Transaction::begin(&self.roots.data, &self.roots.models)?);
        Ok(())
    }

    pub fn identities(&self, rel: &str) -> Result<Vec<(String, FileIdentity)>, DlError> {
        let pin = self.pins.iter().find(|f| f.dest_rel == rel)
            .ok_or_else(|| DlError::new("invalid_installation", rel))?;
        let capture = |name: String| -> Result<_, DlError> {
            let id = file_identity(&self.roots.data, &self.roots.models, &name)?;
            Ok((name, id))
        };
        if pin.extract == Extract::None {
            return Ok(vec![capture(rel.to_owned())?]);
        }
        let mut files = vec![capture(format!("{rel}.json"))?];
        let receipt = installation::receipt(&self.roots, pin)?
            .ok_or_else(|| DlError::new("invalid_installation", rel))?;
        if !installation::valid_archive(&self.roots, pin, &receipt, None)? {
            return Err(DlError::new("invalid_installation", rel));
        }
        for member in receipt.record.files {
            files.push(capture(member.path)?);
        }
        Ok(files)
    }

    pub fn check_space(&self) -> Result<(), DlError> {
        let selected = installation::selection(&self.all, &self.ids);
        installation::check_pins(&self.roots, &selected, &self.addresses, &self.pins)
    }
}

pub fn fetch_plan<T, G>(
    plan: &TransferPlan, cancel: &dyn Fn() -> bool, progress: &ProgressCb,
    activate: impl FnOnce() -> Result<(Option<Vec<u8>>, G), DlError>,
    verify: impl FnOnce() -> Result<(), DlError>, completed: impl FnOnce(&[&Component]) -> T,
) -> Result<T, DlError> {
    let reservation = lock(&plan.reservation).take();
    installation::execute(&plan.roots, reservation,
        #[cfg(all(test, windows, target_arch = "x86_64"))]
        plan.roots.data.as_path(),
        &plan.all, &plan.ids, &plan.addresses, cancel, progress, |dest, size| {
            studio_hub_client::neighbors::find_file(dest.file_name()?, size, dest.parent().and_then(Path::file_name))
        }, activate, verify, completed)
}
