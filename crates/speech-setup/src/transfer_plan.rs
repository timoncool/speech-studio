use super::*;

pub struct TransferPlan {
    roots: Roots,
    all: Vec<Component>,
    ids: Vec<String>,
    addresses: Vec<(&'static str, &'static str)>,
    pins: Vec<&'static FileSpec>,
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
        Ok(Self { roots, all, ids, addresses, pins })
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
    installation::execute(&plan.roots,
        #[cfg(all(test, windows, target_arch = "x86_64"))]
        plan.roots.data.as_path(),
        &plan.all, &plan.ids, &plan.addresses, cancel, progress, |dest, size| {
            studio_hub_client::neighbors::find_file(dest.file_name()?, size, dest.parent().and_then(Path::file_name))
        }, activate, verify, completed)
}
