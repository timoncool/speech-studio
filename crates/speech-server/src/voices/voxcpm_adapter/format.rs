use std::{collections::HashSet, fmt};

use anyhow::{ensure, Context, Result};
use safetensors::tensor::{Dtype, Metadata, SafeTensors};
use serde::de::{DeserializeSeed, Error, IgnoredAny, MapAccess, Visitor};
use serde::Deserializer;

use super::Factors;

const HEADER_LIMIT: usize = 128 * 1024;
const BRANCHES: [(&str, usize, usize); 4] = [
    ("base_lm", 28, 2048),
    ("residual_lm", 8, 2048),
    ("feat_encoder.encoder", 12, 1024),
    ("feat_decoder.estimator.decoder", 12, 1024),
];

pub(super) fn projections() -> Vec<(String, usize, usize)> {
    let mut modules = Vec::with_capacity(120);
    for (branch, layers, input) in BRANCHES {
        for layer in 0..layers {
            for (target, output) in [("q_proj", 2048), ("v_proj", 256)] {
                let name = format!("{branch}.layers.{layer}.self_attn.{target}");
                modules.push((name, input, output));
            }
        }
    }
    modules
}

fn header_end(
    prefix: &[u8],
    total: usize,
    factors: Factors,
    modules: &[(String, usize, usize)],
) -> Result<usize> {
    ensure!(factors.rank > 0 && factors.alpha.is_finite() && factors.alpha > 0., "invalid factors");
    let size = u64::from_le_bytes(prefix.get(..8).context("missing header")?.try_into()?);
    // Even without JSON punctuation every factor name must occur verbatim
    // or in a longer escaped representation.
    let minimum: usize = modules.iter().map(|(name, _, _)| 2 * (name.len() + ".lora_a".len())).sum();
    ensure!((minimum.max(2) as u64..=HEADER_LIMIT as u64).contains(&size), "invalid header size");
    let end = size as usize + 8;
    let mut expected = end;
    for (_, input, output) in modules {
        expected = input.checked_add(*output)
            .and_then(|n| n.checked_mul(factors.rank as usize))
            .and_then(|n| n.checked_mul(4))
            .and_then(|n| n.checked_add(expected))
            .context("adapter size overflow")?;
    }
    ensure!(expected == total, "wrong adapter length");
    Ok(end)
}

pub(super) fn check_size(prefix: &[u8], total: usize, factors: Factors) -> Result<()> {
    header_end(prefix, total, factors, &projections())?;
    Ok(())
}

/// Reject impossible maps before allocating the file-sized safetensors buffer.
pub(super) fn check_header(header: &[u8], factors: Factors) -> Result<()> {
    check_map_header(header, factors, &projections())
}

fn check_map_header(header: &[u8], factors: Factors, modules: &[(String, usize, usize)]) -> Result<()> {
    serde_json::Deserializer::from_slice(header).deserialize_map(UniqueKeys(false))?;
    // Metadata::deserialize uses the crate's checked Metadata::new, including
    // contiguous offsets and checked byte counts for every tensor.
    let metadata: Metadata = serde_json::from_slice(header)?;
    check_factors(&metadata, factors)?;
    ensure!(metadata.tensors().len() == 2 * modules.len(), "wrong tensor count");
    for (name, input, output) in modules {
        let rank = factors.rank as usize;
        for (suffix, shape) in [("a", [rank, *input]), ("b", [*output, rank])] {
            let info = metadata.info(&format!("{name}.lora_{suffix}")).context("missing factor")?;
            ensure!(info.dtype == Dtype::F32 && info.shape == shape,
                "invalid factor header");
        }
    }
    Ok(())
}

fn check_factors(header: &Metadata, factors: Factors) -> Result<()> {
    let meta = header.metadata().as_ref().context("missing LoRA metadata")?;
    let rank = meta.get("lora_rank").context("missing rank")?.parse::<u32>()?;
    let alpha = meta.get("lora_alpha").context("missing alpha")?.parse::<f32>()?;
    ensure!(rank == factors.rank && alpha == factors.alpha, "LoRA factors mismatch");
    ensure!(matches!(meta.get("lora_targets").map(String::as_str),
        Some("q_proj,v_proj" | "v_proj,q_proj")), "LoRA targets mismatch");
    Ok(())
}

// Map deserialization can discard duplicate keys before shape validation.
struct UniqueKeys(bool);

impl<'de> Visitor<'de> for UniqueKeys {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("unique safetensors keys")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<(), M::Error> {
        let mut seen = HashSet::new();
        while let Some(key) = map.next_key::<String>()? {
            if !seen.insert(key.to_lowercase()) {
                return Err(M::Error::custom("duplicate key"));
            }
            if self.0 {
                map.next_value::<IgnoredAny>()?;
            } else {
                map.next_value_seed(UniqueKeys(true))?;
            }
        }
        Ok(())
    }
}

impl<'de> DeserializeSeed<'de> for UniqueKeys {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, de: D) -> Result<(), D::Error> {
        de.deserialize_map(self)
    }
}

pub(crate) fn validate(bytes: &[u8], factors: Factors) -> Result<()> {
    validate_map(bytes, factors, &projections())
}

pub(super) fn validate_map(
    bytes: &[u8],
    factors: Factors,
    modules: &[(String, usize, usize)],
) -> Result<()> {
    let end = header_end(bytes, bytes.len(), factors, modules)?;
    // Establish the exact checked payload size before safetensors adds the
    // header length to the last offset in read_metadata.
    check_map_header(&bytes[8..end], factors, modules)?;
    let rank = factors.rank;

    let tensors = SafeTensors::deserialize(bytes)?;
    ensure!(tensors.len() == modules.len() * 2, "wrong tensor count");
    let mut updated = false;
    for (module, input, output) in modules {
        let rank = rank as usize;
        for (suffix, shape) in [("a", [rank, *input]), ("b", [*output, rank])] {
            let tensor = tensors.tensor(&format!("{module}.lora_{suffix}"))?;
            ensure!(tensor.dtype() == Dtype::F32 && tensor.shape() == shape, "invalid LoRA tensor");
            ensure!(shape[0].checked_mul(shape[1]).and_then(|n| n.checked_mul(4))
                == Some(tensor.data().len()), "wrong tensor size");
            for chunk in tensor.data().chunks_exact(4) {
                let value = f32::from_le_bytes(chunk.try_into()?);
                ensure!(value.is_finite(), "nonfinite LoRA weight");
                updated |= suffix == "b" && value != 0.;
            }
        }
    }
    ensure!(updated, "no LoRA B update");
    Ok(())
}
