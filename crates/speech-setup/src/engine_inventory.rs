use super::*;
use std::sync::LazyLock;

#[derive(serde::Deserialize)]
struct File<'a> {
    path: String,
    remote: String,
    sha256: &'a str,
    bytes: u64,
}

#[derive(serde::Deserialize)]
struct Entry<'a> {
    variant: &'a str,
    engine: &'a str,
    family: &'a str,
    title: String,
    #[serde(default)]
    description: String,
    name: String,
    category: &'a str,
    #[serde(default)]
    languages: Vec<String>,
    #[serde(default)]
    gated: bool,
    repo: &'a str,
    revision: &'a str,
    #[serde(borrow)]
    files: Vec<File<'a>>,
}

fn permanent(value: String) -> &'static str {
    value.leak()
}

// FileSpec uses static references. Allocate only once for the built-in document.
static INVENTORY: LazyLock<Vec<(Component, serde_json::Value)>> = LazyLock::new(|| {
    let rows: Vec<Entry<'static>> =
        serde_json::from_str(include_str!("../../../distribution/engine-inventory.json"))
            .expect("engine inventory");
    rows.into_iter().filter(|row| row.variant != "drama_q4" && (row.engine != "drama-rs" || !cfg!(target_os="macos"))).map(|row| {
        let id = permanent(format!("weights-{}", row.variant));
        let dir = if row.engine == "drama-rs" { "drama-3" } else if row.family == "auk" { "AuK" } else { id };
        // The VAE is required by every AuK variant; it owns the shared tokenizer and config.
        let files = row.files.into_iter().filter(|file| row.family != "auk" || row.variant == "auk_vae_f32" || file.path.ends_with(".gguf")).map(|file| FileSpec {
            url: permanent(format!("https://huggingface.co/{}/resolve/{}/{}",row.repo,row.revision,file.remote)),
            dest_rel: permanent(format!("models/{}/{}",dir,file.path)),
            size: file.bytes, sha256: file.sha256, extract: Extract::None,
        }).collect::<Vec<_>>().leak();
        let markers = files.iter().map(|file| Marker { rel:file.dest_rel, expect:file.size }).collect::<Vec<_>>().leak();
        let component = Component { id, name:row.name, purpose:row.title, requirement:Requirement::Optional,
            delivery:Delivery::Download, size:files.iter().map(|f|f.size).sum(), files, markers, external_url:None };
        let detail = serde_json::json!({"engine":row.engine,"family":row.family,"title":component.purpose,
            "description":row.description,"category":row.category,"languages":row.languages,"gated":row.gated,"source":format!("https://huggingface.co/{}",row.repo)});
        (component,detail)
    }).collect()
});

pub(super) fn extend(all: &mut Vec<Component>) {
    let existing: std::collections::HashSet<_> = all
        .iter()
        .flat_map(|c| c.files.iter().map(|f| f.sha256))
        .collect();
    all.extend(
        INVENTORY
            .iter()
            .filter(|(c, _)| !c.files.iter().all(|f| existing.contains(f.sha256)))
            .map(|(c, _)| c.clone()),
    );
}

pub fn details() -> serde_json::Value {
    serde_json::Value::Object(
        INVENTORY
            .iter()
            .map(|(c, d)| (c.id.to_owned(), d.clone()))
            .collect(),
    )
}

#[test]
fn inventory_is_optional_pinned_data() {
    let mut ids = std::collections::HashSet::new();
    for (c, _) in INVENTORY.iter() {
        assert!(ids.insert(c.id.to_lowercase()) && !c.files.is_empty());
        assert!(matches!(c.requirement, Requirement::Optional));
        for f in c.files {
            assert!(f.dest_rel.starts_with("models/") && !f.dest_rel.contains(".."));
            assert!(f.url.starts_with("https://huggingface.co/") && !f.url.contains("/main/"));
            assert!(f.size > 0 && f.sha256.len() == 64);
        }
    }
}

#[test]
fn inventory_forms_real_transfer_plans_without_network() {
    let root = tempfile::tempdir().unwrap();
    let models = root.path().join("models");
    std::fs::create_dir(&models).unwrap();
    for (component, _) in INVENTORY.iter() {
        TransferPlan::full(root.path(), &models, vec![component.clone()], &[component.id.to_owned()])
            .unwrap_or_else(|e| panic!("{}: {:?}", component.id, e));
    }
}
