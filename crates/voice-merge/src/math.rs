use half::{bf16, f16};

mod k_quants;

/// Elements and bytes per GGML storage block.
pub fn block_layout(dtype: u32) -> Option<(usize, usize)> {
    match dtype {
        0 => Some((1, 4)),
        1 | 30 => Some((1, 2)),
        8 => Some((32, 34)),
        12 => Some((256, 144)),
        14 => Some((256, 210)),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Mode {
    DeltaF32,
    RankwiseF32,
    RoundedBf16Delta,
}

/// Decode a contiguous floating-point factor from little-endian storage.
pub fn decode(data: &[u8], dtype: u32) -> Result<Vec<f32>, String> {
    let size = match dtype {
        0 => 4,
        1 | 30 => 2,
        _ => return Err(format!("unsupported factor dtype {dtype}")),
    };
    if !data.len().is_multiple_of(size) {
        return Err("truncated floating-point factor".into());
    }
    data.chunks_exact(size)
        .map(|v| {
            let x = match dtype {
                0 => f32::from_le_bytes([v[0], v[1], v[2], v[3]]),
                1 => f16::from_bits(u16::from_le_bytes([v[0], v[1]])).to_f32(),
                _ => bf16::from_bits(u16::from_le_bytes([v[0], v[1]])).to_f32(),
            };
            finite(x)
        })
        .collect()
}

fn finite(x: f32) -> Result<f32, String> {
    if x.is_finite() {
        Ok(x)
    } else {
        Err("non-finite value in weight merge".into())
    }
}

fn rounded_bf16(x: f32) -> Result<f32, String> {
    finite(bf16::from_f32(finite(x)?).to_f32())
}

/// Merge one output row. A is rank by input width, and B is one rank-sized row.
/// Output is committed only after the entire row has been validated.
pub fn merge(
    row: &mut [u8],
    dtype: u32,
    a: &[f32],
    b_row: &[f32],
    scale: f32,
    mode: Mode,
) -> Result<(), String> {
    let (elements, bytes) =
        block_layout(dtype).ok_or_else(|| format!("unsupported weight dtype {dtype}"))?;
    if !row.len().is_multiple_of(bytes) {
        return Err("invalid weight row size".into());
    }
    let width = (row.len() / bytes)
        .checked_mul(elements)
        .ok_or("weight row size overflow")?;
    if width == 0 || b_row.is_empty() || b_row.len().checked_mul(width) != Some(a.len()) {
        return Err("invalid low-rank factor dimensions".into());
    }
    finite(scale)?;
    for &x in b_row {
        finite(x)?;
    }
    let mut values = Vec::with_capacity(width);
    if matches!(dtype, 12 | 14) {
        for block in row.chunks_exact(bytes) {
            values.extend(k_quants::decode(block, dtype)?);
        }
    } else if dtype == 8 {
        for block in row.chunks_exact(34) {
            let d = f16::from_bits(u16::from_le_bytes([block[0], block[1]])).to_f32();
            finite(d)?;
            values.extend(block[2..].iter().map(|&q| (q as i8 as f32) * d));
        }
    } else {
        let size = if dtype == 0 { 4 } else { 2 };
        for bytes in row.chunks_exact(size) {
            let base = match dtype {
                0 => f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
                1 => f16::from_bits(u16::from_le_bytes([bytes[0], bytes[1]])).to_f32(),
                _ => bf16::from_bits(u16::from_le_bytes([bytes[0], bytes[1]])).to_f32(),
            };
            values.push(finite(base)?);
        }
    }

    let rankwise = matches!(mode, Mode::RankwiseF32);
    let mut product = if rankwise {
        Vec::new()
    } else {
        vec![0.0; width]
    };
    let accum = if rankwise { &mut values } else { &mut product };
    for (&bk, a_row) in b_row.iter().zip(a.chunks_exact(width)) {
        let coefficient = if rankwise { finite(scale * bk)? } else { bk };
        if rankwise && coefficient == 0.0 {
            // The reference skips this rank, so validate its otherwise unused input.
            if a_row.iter().any(|x| !x.is_finite()) {
                return Err("non-finite value in weight merge".into());
            }
            continue;
        }
        for (value, &av) in accum.iter_mut().zip(a_row) {
            *value += coefficient * av;
        }
    }
    if !rankwise {
        for (value, delta) in values.iter_mut().zip(product) {
            let delta = finite(scale * finite(delta)?)?;
            *value = match mode {
                Mode::RoundedBf16Delta => rounded_bf16(*value + rounded_bf16(delta)?)?,
                _ => finite(*value + delta)?,
            };
        }
    } else if values.iter().any(|x| !x.is_finite()) {
        return Err("non-finite value in weight merge".into());
    }

    let mut output = row.to_vec();
    if matches!(dtype, 12 | 14) {
        for (block, values) in output.chunks_exact_mut(bytes).zip(values.chunks_exact(256)) {
            k_quants::encode(values, dtype, block)?;
        }
    } else if dtype == 8 {
        for (block, values) in output.chunks_exact_mut(34).zip(values.chunks_exact(32)) {
            let mut max_abs = 0.0_f32;
            for &value in values {
                max_abs = max_abs.max(value.abs());
            }
            let d = max_abs / 127.0;
            let encoded = f16::from_f32(d);
            finite(encoded.to_f32())?;
            let inv = if d != 0.0 { finite(1.0 / d)? } else { 0.0 };
            block[..2].copy_from_slice(&encoded.to_bits().to_le_bytes());
            for (j, v) in values.iter().enumerate() {
                let q = finite(v * inv)?.round();
                if !(-127.0..=127.0).contains(&q) {
                    return Err("Q8_0 quantization overflow".into());
                }
                block[j + 2] = q as i8 as u8;
            }
        }
    } else {
        let size = if dtype == 0 { 4 } else { 2 };
        for (bytes, value) in output.chunks_exact_mut(size).zip(values) {
            match dtype {
                0 => bytes.copy_from_slice(&value.to_le_bytes()),
                1 => {
                    let v = f16::from_f32(value);
                    finite(v.to_f32())?;
                    bytes.copy_from_slice(&v.to_bits().to_le_bytes());
                }
                _ => {
                    let v = bf16::from_f32(value);
                    finite(v.to_f32())?;
                    bytes.copy_from_slice(&v.to_bits().to_le_bytes());
                }
            }
        }
    }
    row.copy_from_slice(&output);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rankwise_accumulates_into_base_in_rank_order() {
        let mut delta = 100_000_000.0_f32.to_le_bytes();
        let mut rankwise = delta;
        let a = [-100_000_000.0, 1.0];
        let b = [1.0, 1.0];
        merge(&mut delta, 0, &a, &b, 1.0, Mode::DeltaF32).unwrap();
        merge(&mut rankwise, 0, &a, &b, 1.0, Mode::RankwiseF32).unwrap();
        assert_eq!(f32::from_le_bytes(delta), 0.0);
        assert_eq!(f32::from_le_bytes(rankwise), 1.0);
    }

    #[test]
    fn rounded_mode_rounds_delta_then_sum() {
        let mut row = 1.0_f32.to_le_bytes();
        merge(&mut row, 0, &[0.00394], &[1.0], 1.0, Mode::RoundedBf16Delta).unwrap();
        assert_eq!(f32::from_le_bytes(row), 1.0078125);
        let mut row = 0.999_f32.to_le_bytes();
        merge(&mut row, 0, &[0.00394], &[1.0], 1.0, Mode::RoundedBf16Delta).unwrap();
        assert_eq!(f32::from_le_bytes(row), 1.0);
    }

    #[test]
    fn floating_formats_and_row_major_factors() {
        for dtype in [0, 1, 30] {
            let mut row = match dtype {
                0 => [1.0_f32, 2.0]
                    .iter()
                    .flat_map(|v| v.to_le_bytes())
                    .collect::<Vec<_>>(),
                1 => [1.0_f32, 2.0]
                    .iter()
                    .flat_map(|v| f16::from_f32(*v).to_bits().to_le_bytes())
                    .collect(),
                _ => [1.0_f32, 2.0]
                    .iter()
                    .flat_map(|v| bf16::from_f32(*v).to_bits().to_le_bytes())
                    .collect(),
            };
            merge(
                &mut row,
                dtype,
                &[1.0, 2.0, 3.0, 4.0],
                &[2.0, -1.0],
                0.5,
                Mode::DeltaF32,
            )
            .unwrap();
            assert_eq!(decode(&row, dtype).unwrap(), [0.5, 2.0]);
        }
    }

    #[test]
    fn q8_reference_blocks_and_zero() {
        let mut row = vec![0u8; 68];
        row[0..2].copy_from_slice(&f16::from_f32(1.0).to_bits().to_le_bytes());
        row[2] = 127;
        row[3] = (-127i8) as u8;
        let original = row.clone();
        merge(&mut row, 8, &[0.0; 64], &[1.0], 1.0, Mode::DeltaF32).unwrap();
        assert_eq!(row, original);
        let mut a = [0.0; 64];
        a[32] = 2.0;
        merge(&mut row, 8, &a, &[1.0], 1.0, Mode::DeltaF32).unwrap();
        assert_eq!(
            &row[34..36],
            &f16::from_f32(2.0 / 127.0).to_bits().to_le_bytes()
        );
        assert_eq!(row[36], 127);
        assert!(row[37..].iter().all(|&x| x == 0));
    }

    #[test]
    fn rejects_invalid_inputs_without_partial_writes() {
        let mut row = [1.0_f32.to_le_bytes(), f32::INFINITY.to_le_bytes()].concat();
        let original = row.clone();
        assert!(merge(&mut row, 0, &[1.0, 1.0], &[1.0], 1.0, Mode::DeltaF32).is_err());
        assert_eq!(row, original);
        assert!(merge(&mut row, 8, &[], &[1.0], 1.0, Mode::DeltaF32).is_err());
        assert!(decode(&[0], 1).is_err());
        assert!(decode(&[0, 0], 8).is_err());
        let mut half_row = f16::from_f32(65504.0).to_bits().to_le_bytes();
        let before = half_row;
        assert!(merge(&mut half_row, 1, &[65504.0], &[1.0], 1.0, Mode::DeltaF32).is_err());
        assert_eq!(half_row, before);
        assert!(merge(&mut half_row, 1, &[0.0], &[1.0], f32::NAN, Mode::DeltaF32).is_err());
        assert!(merge(
            &mut half_row,
            1,
            &[f32::NAN],
            &[0.0],
            1.0,
            Mode::RankwiseF32
        )
        .is_err());
        assert_eq!(half_row, before);
        let mut float_row = 1.0_f32.to_le_bytes();
        assert!(merge(&mut float_row, 0, &[f32::MAX], &[2.0], 0.0, Mode::DeltaF32).is_err());
        assert_eq!(float_row, 1.0_f32.to_le_bytes());
    }
}
