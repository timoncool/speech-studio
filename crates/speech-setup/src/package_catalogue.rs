//! The value of `packages` in an authenticated catalogue, not the signed envelope.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Host ABI allow-list shared with the offline catalogue compiler, never obtained over the network.
pub const RUNTIME_LAYOUTS: &str = include_str!("runtime-layouts.json");

#[path = "package_catalogue/resolve.rs"]
mod resolve;
#[path = "package_catalogue/validation.rs"]
mod validation;
pub(crate) use validation::address as valid_source;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Error {
    pub code: &'static str,
    /// Only identifiers from a validated document, never caller input or parser messages.
    pub unit_id: Option<String>,
    pub release_id: Option<String>,
}

impl Error {
    fn new(code: &'static str) -> Self {
        Self { code, unit_id: None, release_id: None }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.code)?;
        if let Some(unit) = &self.unit_id {
            write!(f, " ({unit})")?;
        }
        if let Some(release) = &self.release_id {
            write!(f, " ({release})")?;
        }
        Ok(())
    }
}

impl std::error::Error for Error {}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Catalogue(Document);

impl<'de> Deserialize<'de> for Catalogue {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut doc = Document::deserialize(deserializer)?;
        validation::validate(&mut doc).map_err(serde::de::Error::custom)?;
        Ok(Self(doc))
    }
}

impl Catalogue {
    pub fn units(&self) -> &[Unit] {
        &self.0.units
    }

    /// Validated, pinned objects. Hosts still impose their own layout and ABI rules.
    pub fn files(&self) -> &[FileEntry] {
        &self.0.files
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    format: u32,
    files: Vec<FileEntry>,
    units: Vec<Unit>,
}

pub fn parse(bytes: &[u8]) -> Result<Catalogue, Error> {
    let mut doc: Document = serde_json::from_slice(bytes).map_err(|_| Error::new("bad_document"))?;
    validation::validate(&mut doc)?;
    Ok(Catalogue(doc))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Root {
    Models,
    Tools,
    Runtime,
    Voice,
    Training,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Extract {
    None,
    Flat,
    Libs,
    Tree,
    Pick,
}

impl Root {
    pub fn destination(self, path: &str) -> String {
        let prefix = match self {
            Self::Models => "models",
            Self::Tools => "tools",
            Self::Runtime => "models/runtime",
            Self::Voice => "models/voices",
            Self::Training => "models/training",
        };
        format!("{prefix}/{path}")
    }
}

impl FileEntry {
    pub fn marker_bytes(&self) -> Option<u64> {
        let marker = self.marker.as_ref()?;
        if self.extract == Extract::None {
            return (marker == &self.path).then_some(self.bytes);
        }
        self.contents.iter().find(|m| self.member_path(m) == *marker).map(|m| m.bytes)
    }

    pub fn same_execution(&self, other: &Self) -> bool {
        self.file_id == other.file_id && self.role == other.role && self.root == other.root
            && self.path == other.path && self.bytes == other.bytes && self.sha256 == other.sha256
            && self.extract == other.extract && self.contents == other.contents && self.marker == other.marker
    }

    pub fn member_path(&self, member: &Member) -> String {
        let name = if self.extract == Extract::Tree {
            member.path.as_str()
        } else {
            member.path.rsplit('/').next().unwrap()
        };
        match self.path.rsplit_once('/') {
            Some((folder, _)) => format!("{folder}/{name}"),
            None => name.to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileEntry {
    pub file_id: String,
    pub role: String,
    pub root: Root,
    pub path: String,
    pub url: String,
    #[serde(default)]
    pub mirrors: Vec<String>,
    pub bytes: u64,
    pub sha256: String,
    pub extract: Extract,
    #[serde(default)]
    pub contents: Vec<Member>,
    /// Root-relative installed file, not a second destination.
    pub marker: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Member {
    /// Exact archive name. Tree preserves it; the other modes use its basename.
    pub path: String,
    pub role: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Model,
    Engine,
    Runtime,
    Tool,
    Trainer,
    Adapter,
    Recipe,
    Data,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Unit {
    pub unit_id: String,
    pub kind: Kind,
    pub family: String,
    pub label: Label,
    pub releases: Vec<Release>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Label {
    pub en: String,
    pub ru: String,
    pub zh: String,
    pub es: String,
    pub pt: String,
    pub fr: String,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Release {
    pub release_id: String,
    pub version: String,
    pub order: u64,
    pub protocol: String,
    pub abi: String,
    #[serde(default)]
    pub withdrawn: bool,
    pub reason: Option<String>,
    pub builds: Vec<Build>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Build {
    pub variant: String,
    pub os: String,
    pub arch: String,
    pub backend: String,
    #[serde(default)]
    pub requirements: Requirements,
    pub roles: Vec<Role>,
    #[serde(default)]
    pub needs: Vec<Need>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Requirements {
    #[serde(default)]
    pub features: Vec<String>,
    /// Numeric components, e.g. [2, 31], compared with implicit trailing zeroes.
    pub min_driver: Option<Vec<u32>>,
    pub min_libc: Option<Vec<u32>>,
    pub training: Option<Training>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Training {
    pub base_revision: String,
    pub quant: String,
    pub resume_schema: u32,
    pub outputs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Role {
    pub role: String,
    pub file_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Need {
    pub unit_id: String,
    pub release_id: String,
    pub abi: String,
    #[serde(default)]
    pub optional: bool,
}

/// Local policy, never deserialized from the catalogue.
#[derive(Debug)]
pub struct Host {
    pub os: String,
    pub arch: String,
    pub backend: String,
    pub variants: BTreeMap<String, String>,
    pub features: BTreeSet<String>,
    pub driver: Option<Vec<u32>>,
    pub libc: Option<Vec<u32>>,
    pub adapters: Vec<Adapter>,
}

#[derive(Debug)]
pub struct Adapter {
    pub kind: Kind,
    pub family: String,
    pub protocol: String,
    pub abi: String,
    pub variant: String,
    pub training: Option<Training>,
    /// Complete layout: no missing roles and no extra writes.
    pub files: Vec<FileRule>,
}

#[derive(Debug)]
pub struct FileRule {
    pub role: String,
    pub root: Root,
    /// Exact path or a host template with {unit_id} and {release_id} segments.
    pub path: String,
    pub extract: Extract,
    /// Member path to role.
    pub members: BTreeMap<String, String>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Plan<'a> {
    /// Dependencies before their consumers.
    pub units: Vec<Selected<'a>>,
    pub files: Vec<&'a FileEntry>,
    pub bytes: u64,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Selected<'a> {
    pub unit_id: &'a str,
    pub kind: Kind,
    pub family: &'a str,
    pub label: &'a Label,
    pub release_id: &'a str,
    pub version: &'a str,
    pub order: u64,
    pub protocol: &'a str,
    pub abi: &'a str,
    pub build: Build,
    pub pinned: bool,
    pub skipped: Vec<Skipped<'a>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Skipped<'a> {
    pub release_id: &'a str,
    pub cause: Error,
}

impl Plan<'_> {
    /// Transport and presentation changes do not invalidate an execution.
    pub fn same_execution(&self, other: &Plan<'_>) -> bool {
        self.units.len() == other.units.len()
            && self.units.iter().zip(&other.units).all(|(a, b)| {
                a.unit_id == b.unit_id && a.kind == b.kind && a.family == b.family
                    && a.release_id == b.release_id && a.protocol == b.protocol && a.abi == b.abi
                    && a.build == b.build
            })
            && self.files.len() == other.files.len()
            && self.files.iter().zip(&other.files).all(|(a, b)| a.same_execution(b))
    }
}
