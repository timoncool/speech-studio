use super::*;
use crate::engines::models::{Gemma, GEMMA};

impl JobSnapshot {
    pub(crate) fn gemma_vision(&self, model: &Gemma, device: Option<&Lease>)
        -> Result<Option<(PathBuf, PathBuf)>>
    {
        ensure!(GEMMA.iter().any(|known| known.unit == model.unit && known.projector == model.projector
            && known.quant == model.quant && known.abi == model.abi && known.weights == model.weights
            && known.mmproj == model.mmproj), "incompatible_abi");
        let separate = self.0.selected.contains_key(model.projector);
        let Some(receipt) = self.0.selected.get(model.unit) else {
            ensure!(!separate && device.is_none(), "missing_weights");
            return Ok(None);
        };
        let acquired;
        let weights: &Lease = match device {
            Some(lease) => lease,
            None => {
                acquired = self.acquire(model.unit)?;
                &acquired
            }
        };
        ensure!(Arc::ptr_eq(&weights.owner, &self.0.owner) && weights.receipt == *receipt
            && receipt.unit == model.unit, "generation_changed");
        let projector = if separate { Some(self.acquire(model.projector)?) } else { None };
        let catalogue = self.0.owner.catalogue();
        receipt.validate(&catalogue)?;
        if let Some(projector) = &projector {
            let other = &projector.receipt;
            ensure!(other.unit == model.projector && !receipt.conflicts(other), "incompatible_abi");
            other.validate(&catalogue)?;
            // A text-only receipt omits the optional edge. Resolve both exact releases
            // together so check_gemma authenticates the edge as well as the two pins.
            catalogue.resolve(acpp_server::asset::Build::Cpu,
                &[receipt.unit.clone(), other.unit.clone()],
                &Map::from([(receipt.unit.clone(), receipt.release.clone()), (other.unit.clone(), other.release.clone())]),
                Map::from([(receipt.unit.clone(), receipt.variant.clone()), (other.unit.clone(), other.variant.clone())]))?;
        } else {
            ensure!(receipt.units.contains_key(model.projector), "missing_projector");
        }
        let paths = (weights.lookup(&format!("models/{}", model.weights))?,
            projector.as_deref().unwrap_or(weights).lookup(&format!("models/{}", model.mmproj))?);
        ensure!(self.0.owner.catalogue().digest() == catalogue.digest(), "catalogue_changed");
        Ok(Some(paths))
    }
}

#[cfg(test)]
fn gemma_document() -> serde_json::Value {
    let doc: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../distribution/components-src/analysis.json")).unwrap();
    serde_json::json!({"format": doc["format"], "units": doc["units"], "files": doc["files"]})
}

#[cfg(test)]
impl Sessions {
    pub(crate) fn gemma_fixture(self: &Arc<Self>, model: &Gemma, selected: &[&str], cached: &[&str])
        -> JobSnapshot
    {
        use std::fs;
        let catalogue = Snapshot::fixture(serde_json::from_value(gemma_document()).unwrap());
        self.set_fixture(catalogue.clone());
        let mut receipts = Vec::new();
        for &unit in selected {
            let release = &catalogue.units().unwrap().iter().find(|item| item.unit_id == unit)
                .unwrap().releases[0].release_id;
            let (receipt, _) = Receipt::resolve(&catalogue, unit, release, model.quant).unwrap();
            let dir = self.root.join(BASE).join(&receipt.key);
            if !dir.try_exists().unwrap() {
                fs::create_dir_all(&dir).unwrap();
                fs::write(dir.join("receipt.json"), serde_json::to_vec(&receipt).unwrap()).unwrap();
                for member in &receipt.files {
                    let path = receipt.member_path(&self.root, member).unwrap();
                    fs::create_dir_all(path.parent().unwrap()).unwrap();
                    fs::write(path, unit).unwrap();
                }
            }
            receipts.push(receipt);
        }
        self.access(|live| {
            live.index.selected.clear();
            for receipt in receipts {
                live.index.selected.insert(receipt.unit.clone(), receipt.key.clone());
                live.index.installed.insert(receipt.key.clone(), receipt);
            }
            Ok(())
        }).unwrap();
        let snapshot = self.pin().unwrap();
        // Model already-acquired leases without materializing gigabytes. Cold slots
        // still run full acquisition and must reject the tiny stand-ins.
        for &unit in cached {
            let receipt = snapshot.0.selected[unit].clone();
            self.access(|live| {
                *live.users.entry(receipt.key.clone()).or_default() += 1;
                Ok(())
            }).unwrap();
            let lease = Lease { owner: self.clone(), receipt, _permit: self.permit().unwrap() };
            snapshot.0.leases.lock().unwrap().insert(unit.into(), Arc::new(lease));
        }
        snapshot
    }
}

#[cfg(test)]
#[test]
fn independently_valid_receipts_cannot_replace_a_missing_vision_edge() {
    let dir = tempfile::tempdir().unwrap();
    let sessions = model_storage::sessions(dir.path());
    let model = &GEMMA[1];
    let pair = [model.unit, model.projector];
    let job = sessions.gemma_fixture(model, &pair, &pair);
    let mut doc = gemma_document();
    let weights = doc["units"].as_array_mut().unwrap().iter_mut().find(|unit| unit["unit_id"] == model.unit).unwrap();
    weights["releases"][0]["builds"][0]["needs"] = serde_json::json!([]);
    sessions.set_fixture(Snapshot::fixture(serde_json::from_value(doc).unwrap()));
    assert_eq!(job.gemma_vision(model, None).unwrap_err().to_string(), "gemma_pair_required");
}
