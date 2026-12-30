use super::*;
use std::collections::{HashMap, HashSet};

#[cfg(test)]
#[path = "platform_tests.rs"]
mod platform_tests;

fn id(value: &str) -> bool {
    value.len() <= 96 && value.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && !value.ends_with('.') && !value.contains("..")
        && value.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
}

fn text(value: &str) -> bool {
    !value.is_empty() && value.trim() == value && !value.chars().any(char::is_control)
}

pub(crate) fn address(value: &str) -> bool {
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
    if value == "models/drama3/.gitattributes" {
        return true;
    }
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
    files: HashMap<String, u8>,
    directories: HashSet<String>,
}

impl Destinations {
    fn install(&mut self, root: Root, path: &str, systems: u8) -> Result<(), Error> {
        let destination = root.destination(path);
        let lower = destination.to_ascii_lowercase();
        if lower == "models/active.json" || lower.starts_with("models/active.json/")
            || lower.split('/').any(|s| s.ends_with(".part") || s.ends_with(".part.done") || s.ends_with(".json.tmp"))
        {
            return Err(Error::new("bad_path"));
        }
        self.add(&destination, systems)
    }

    fn add(&mut self, value: &str, systems: u8) -> Result<(), Error> {
        if !path(value) {
            return Err(Error::new("bad_path"));
        }
        let key = value.to_ascii_lowercase();
        for (at, _) in key.match_indices('/') {
            if self.files.contains_key(&key[..at]) {
                return Err(Error::new("destination_conflict"));
            }
            self.directories.insert(key[..at].to_owned());
        }
        let directory = self.directories.contains(&key);
        let occupied = self.files.entry(key).or_default();
        if directory || *occupied & systems != 0 {
            return Err(Error::new("destination_conflict"));
        }
        *occupied |= systems;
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

// Two independently signed macOS downloads form one indivisible Pick installation.
fn mac_program(file: &FileEntry) -> bool {
    let [member] = file.contents.as_slice() else { return false };
    let program = match file.role.as_str() {
        "video" => "ffmpeg",
        "probe" => "ffprobe",
        _ => return false,
    };
    file.root == Root::Tools && file.extract == Extract::Pick
        && file.path == format!("ffmpeg/_{program}.zip")
        && file.marker.as_deref() == Some(format!("ffmpeg/{program}").as_str())
        && member.role == program && member.path == program
}

fn check_file(file: &FileEntry, places: &mut Destinations, systems: u8) -> Result<(), Error> {
    if !id(&file.file_id) || !id(&file.role) {
        return Err(Error::new("bad_id"));
    }
    pin(file.bytes, &file.sha256)?;
    if !address(&file.url) || !file.mirrors.iter().all(|url| address(url)) {
        return Err(Error::new("bad_url"));
    }
    places.install(file.root, &file.path, systems)?;
    if file.extract == Extract::None {
        if !file.contents.is_empty() || file.marker.as_ref().is_some_and(|m| m != &file.path) {
            return Err(Error::new("direct_contents"));
        }
        return Ok(());
    }
    if file.contents.is_empty() {
        return Err(Error::new("missing_contents"));
    }
    places.install(file.root, &format!("{}.json", file.path), systems)?;
    let mut members = Destinations::default();
    let mut marker_found = file.marker.is_none();
    let mut unpacked = 0u64;
    let qualified_pair = crate::voxcpm_runner::bundle(file);
    let mut roles = HashSet::new();
    let mut names = BTreeSet::new();
    for member in &file.contents {
        if !id(&member.role) {
            return Err(Error::new("bad_id"));
        }
        pin(member.bytes, &member.sha256)?;
        unpacked = unpacked.checked_add(member.bytes).ok_or_else(|| Error::new("size_overflow"))?;
        members.add(&member.path, systems)?;
        let name = member.path.rsplit('/').next().unwrap();
        let target = file.member_path(member);
        places.install(file.root, &target, systems)?;
        if !roles.insert(&member.role) && !qualified_pair {
            return Err(Error::new("bad_roles"));
        }
        names.insert(name);
        if file.extract == Extract::Libs {
            let leaf = name.to_ascii_lowercase();
            if member.path.split('/').any(|p| p.eq_ignore_ascii_case("stubs"))
                || !(leaf.ends_with(".dll") || leaf.ends_with(".so") || leaf.contains(".so."))
            {
                return Err(Error::new("bad_library"));
            }
        }
        marker_found |= file.marker.as_ref() == Some(&target);
    }
    if file.extract == Extract::Pick && names != BTreeSet::from(["ffmpeg", "ffprobe"])
        && names != BTreeSet::from(["ffmpeg.exe", "ffprobe.exe"])
        && !(systems == 4 && mac_program(file))
    {
        return Err(Error::new("bad_pick"));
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
        if matches!(file.extract, Extract::Pick | Extract::Libs) {
            for member in &file.contents {
                let leaf = member.path.rsplit('/').next().unwrap().to_ascii_lowercase();
                let compatible = match (file.extract, build.os.as_str()) {
                    (Extract::Pick, "windows") => leaf.ends_with(".exe"),
                    (Extract::Pick, "linux" | "macos") => !leaf.ends_with(".exe"),
                    (Extract::Libs, "windows") => leaf.ends_with(".dll"),
                    (Extract::Libs, "linux" | "macos") => leaf.ends_with(".so") || leaf.contains(".so."),
                    _ => false,
                };
                if !compatible {
                    return Err(Error::new("bad_platform"));
                }
            }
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
    // Only disjoint OS sets prove that two files cannot share a host.
    let mut os_by_file = HashMap::<&str, u8>::new();
    for release in doc.units.iter().flat_map(|unit| &unit.releases) {
        for build in &release.builds {
            let systems = match build.os.as_str() {
                "windows" => 1,
                "linux" => 2,
                "macos" => 4,
                "any" => u8::MAX,
                other if !id(other) => return Err(Error::new("bad_build")),
                _ => return Err(Error::new("bad_platform")),
            };
            for role in &build.roles {
                *os_by_file.entry(&role.file_id).or_default() |= systems;
            }
        }
    }
    let mut destinations = Destinations::default();
    let mut files = BTreeMap::new();
    let mut pins = BTreeMap::new();
    for file in &mut doc.files {
        // The source importer only accepts visible transport names. Canonicalize before collision checks.
        if file.file_id == "drama3-gitattributes" && file.role == "gitattributes"
            && file.root == Root::Models && file.extract == Extract::None && file.path == "drama3/gitattributes"
        {
            file.path = "drama3/.gitattributes".into();
        }
        file.contents.sort_by(|a, b| a.path.cmp(&b.path));
        // Unreferenced files reserve their paths on every OS.
        let systems = os_by_file.get(file.file_id.as_str()).copied().unwrap_or(u8::MAX);
        check_file(file, &mut destinations, systems)?;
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
                if build.roles.iter().any(|role| mac_program(files[role.file_id.as_str()]))
                    && !(unit.kind == Kind::Tool && unit.family == "tools" && unit.unit_id == "ffmpeg"
                        && release.protocol == "ffmpeg" && release.abi == "cli" && build.variant == "pair"
                        && build.os == "macos" && build.arch == "aarch64" && build.backend == "cpu"
                        && build.roles.len() == 2 && build.needs.is_empty()
                        && build.roles.iter().all(|r| mac_program(files[r.file_id.as_str()])))
                {
                    return Err(Error::new("bad_pick"));
                }
                if unit.unit_id == "official-voices" && (build.os != "any" || !build.needs.is_empty()) {
                    return Err(Error::new("layout_denied"));
                }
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
