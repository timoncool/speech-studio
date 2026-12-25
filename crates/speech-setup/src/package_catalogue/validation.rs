use super::*;
use std::collections::HashSet;

fn id(value: &str) -> bool {
    value.len() <= 96 && value.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && !value.ends_with('.') && !value.contains("..")
        && value.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
}

fn text(value: &str) -> bool {
    !value.is_empty() && value.trim() == value && !value.chars().any(char::is_control)
}

fn address(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("https://") else { return false };
    if rest.starts_with('/') || value.contains(['\\', '@', '?', '#'])
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return false;
    }
    let Ok(url) = reqwest::Url::parse(value) else { return false };
    url.domain().is_some_and(|domain| {
        domain.contains('.') && !domain.ends_with(".localhost") && !domain.ends_with(".local")
            && domain.split('.').all(|part| !part.is_empty()
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
    }) && !url.path().ends_with('/')
}

// Use a portable subset so the collision key is identical on every host.
fn path(value: &str) -> bool {
    value.split('/').all(|segment| {
        if segment.is_empty() || segment.len() > 255 || segment.starts_with(['.', ' '])
            || segment.ends_with(['.', ' '])
            || !segment.bytes().all(|b| b.is_ascii_alphanumeric() || b"._- +()".contains(&b))
        {
            return false;
        }
        let stem = segment.split('.').next().unwrap().trim_end().to_ascii_uppercase();
        !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            && !matches!(stem.as_bytes(), [b'C', b'O', b'M', b'0'..=b'9'] | [b'L', b'P', b'T', b'0'..=b'9'])
    })
}

#[derive(Default)]
struct Destinations {
    files: HashSet<String>,
    directories: HashSet<String>,
}

impl Destinations {
    fn add(&mut self, value: &str) -> Result<(), Error> {
        if !path(value) {
            return Err(Error::new("bad_path"));
        }
        let key = value.to_ascii_lowercase();
        for (at, _) in key.match_indices('/') {
            if self.files.contains(&key[..at]) {
                return Err(Error::new("destination_conflict"));
            }
            self.directories.insert(key[..at].to_owned());
        }
        if self.directories.contains(&key) || !self.files.insert(key) {
            return Err(Error::new("destination_conflict"));
        }
        Ok(())
    }
}

fn pin(bytes: u64, sha256: &str) -> Result<(), Error> {
    if bytes == 0 {
        return Err(Error::new("zero_bytes"));
    }
    if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return Err(Error::new("bad_sha256"));
    }
    Ok(())
}

fn check_file(file: &FileEntry, places: &mut Destinations) -> Result<(), Error> {
    if !id(&file.file_id) || !id(&file.role) {
        return Err(Error::new("bad_id"));
    }
    pin(file.bytes, &file.sha256)?;
    if !address(&file.url) || !file.mirrors.iter().all(|url| address(url)) {
        return Err(Error::new("bad_url"));
    }
    places.add(&file.path)?;
    if file.extract == Extract::None {
        if !file.contents.is_empty() || file.marker.as_ref().is_some_and(|m| m != &file.path) {
            return Err(Error::new("direct_contents"));
        }
        return Ok(());
    }
    if file.contents.is_empty() {
        return Err(Error::new("missing_contents"));
    }
    let mut members = Destinations::default();
    let mut marker_found = file.marker.is_none();
    let mut unpacked = 0u64;
    for member in &file.contents {
        if !id(&member.role) {
            return Err(Error::new("bad_id"));
        }
        pin(member.bytes, &member.sha256)?;
        unpacked = unpacked.checked_add(member.bytes).ok_or_else(|| Error::new("size_overflow"))?;
        members.add(&member.path)?;
        let name = member.path.rsplit('/').next().unwrap();
        let target = match file.path.rsplit_once('/') {
            Some((folder, _)) => format!("{folder}/{name}"),
            None => name.to_owned(),
        };
        places.add(&target)?;
        marker_found |= file.marker.as_ref() == Some(&target);
    }
    if !marker_found {
        return Err(Error::new("bad_marker"));
    }
    Ok(())
}

fn unique_ids(values: &mut [String]) -> bool {
    values.sort();
    values.iter().all(|value| id(value)) && values.windows(2).all(|pair| pair[0] != pair[1])
}

fn check_build(build: &mut Build, kind: Kind, files: &BTreeMap<&str, &FileEntry>) -> Result<(), Error> {
    if ![&build.variant, &build.os, &build.arch, &build.backend].into_iter().all(|s| id(s)) {
        return Err(Error::new("bad_build"));
    }
    let selectors = [build.os.as_str(), build.arch.as_str(), build.backend.as_str()];
    if selectors.contains(&"any") && (selectors != ["any"; 3]
        || !matches!(kind, Kind::Model | Kind::Data | Kind::Adapter | Kind::Recipe))
    {
        return Err(Error::new("bad_platform"));
    }
    let req = &mut build.requirements;
    if !unique_ids(&mut req.features) || req.min_driver.as_ref().is_some_and(Vec::is_empty)
        || req.min_libc.as_ref().is_some_and(Vec::is_empty)
    {
        return Err(Error::new("bad_requirements"));
    }
    if (kind == Kind::Trainer) != req.training.is_some() {
        return Err(Error::new("bad_training"));
    }
    if let Some(training) = &mut req.training {
        if !id(&training.base_revision) || !id(&training.quant) || training.resume_schema == 0
            || training.outputs.is_empty() || !unique_ids(&mut training.outputs)
        {
            return Err(Error::new("bad_training"));
        }
    }
    build.roles.sort_by(|a, b| a.role.cmp(&b.role));
    if build.roles.is_empty() || build.roles.windows(2).any(|pair| pair[0].role == pair[1].role) {
        return Err(Error::new("bad_roles"));
    }
    for role in &build.roles {
        let file = files.get(role.file_id.as_str()).ok_or_else(|| Error::new("unknown_file"))?;
        if role.role != file.role {
            return Err(Error::new("role_mismatch"));
        }
    }
    build.needs.sort_by(|a, b| a.unit_id.cmp(&b.unit_id));
    if build.needs.windows(2).any(|pair| pair[0].unit_id == pair[1].unit_id)
        || build.needs.iter().any(|need| !id(&need.unit_id) || !id(&need.release_id) || !id(&need.abi))
    {
        return Err(Error::new("bad_need"));
    }
    Ok(())
}

pub(super) fn validate(doc: &mut Document) -> Result<(), Error> {
    if doc.format != 1 {
        return Err(Error::new("unsupported_format"));
    }
    let mut destinations = BTreeMap::<Root, Destinations>::new();
    let mut files = BTreeMap::new();
    let mut pins = BTreeMap::new();
    for file in &mut doc.files {
        file.contents.sort_by(|a, b| a.path.cmp(&b.path));
        check_file(file, destinations.entry(file.root).or_default())?;
        if files.insert(file.file_id.as_str(), &*file).is_some() {
            return Err(Error::new("duplicate_file"));
        }
        let layout = (file.bytes, file.extract, &file.contents);
        if pins.insert(&file.sha256, layout).is_some_and(|old| old != layout) {
            return Err(Error::new("pin_conflict"));
        }
    }
    for unit in &mut doc.units {
        if !id(&unit.unit_id) || !id(&unit.family) {
            return Err(Error::new("bad_unit_id"));
        }
        let label = &unit.label;
        if ![&label.en, &label.ru, &label.zh, &label.es, &label.pt, &label.fr].into_iter().all(|s| text(s)) {
            return Err(Error::new("bad_label"));
        }
        if unit.releases.is_empty() {
            return Err(Error::new("missing_release"));
        }
        unit.releases.sort_by_key(|r| std::cmp::Reverse(r.order));
        let mut releases = HashSet::new();
        let mut versions = HashSet::new();
        let mut orders = HashSet::new();
        for release in &mut unit.releases {
            if !id(&release.release_id) || !id(&release.protocol) || !id(&release.abi)
                || !text(&release.version) || release.reason.as_ref().is_some_and(|s| !text(s))
                || !releases.insert(&release.release_id) || !versions.insert(release.version.to_lowercase())
                || !orders.insert(release.order) || (release.builds.is_empty() && !release.withdrawn)
            {
                return Err(Error::new("bad_release"));
            }
            let mut targets = HashSet::new();
            let mut neutral = BTreeMap::new();
            for build in &mut release.builds {
                check_build(build, unit.kind, &files)?;
                let any = build.os == "any";
                if !targets.insert((&build.variant, &build.os, &build.arch, &build.backend))
                    || neutral.insert(&build.variant, any).is_some_and(|other| other != any)
                {
                    return Err(Error::new("ambiguous_build"));
                }
            }
        }
    }
    let ids: HashSet<_> = doc.units.iter().map(|u| u.unit_id.as_str()).collect();
    if ids.len() != doc.units.len() {
        return Err(Error::new("duplicate_unit"));
    }
    for unit in &doc.units {
        for release in &unit.releases {
            for need in release.builds.iter().flat_map(|b| &b.needs) {
                if !need.optional && !ids.contains(need.unit_id.as_str()) {
                    return Err(Error::new("unknown_dependency"));
                }
            }
        }
    }
    Ok(())
}
