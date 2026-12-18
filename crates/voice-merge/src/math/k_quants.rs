/*
 * K-quant routines adapted from ggml-quants.c.
 * Copyright (c) 2023-2026 The ggml authors
 *
 * Permission is hereby granted, free of charge, to any person obtaining a copy
 * of this software and associated documentation files (the "Software"), to deal
 * in the Software without restriction, including without limitation the rights
 * to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
 * copies of the Software, and to permit persons to whom the Software is
 * furnished to do so, subject to the following conditions:
 *
 * The above copyright notice and this permission notice shall be included in all
 * copies or substantial portions of the Software.
 *
 * THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
 * IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
 * FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
 * AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
 * LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
 * OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
 * SOFTWARE.
 */
use super::finite;
use half::f16;

const EPS: f32 = 1e-15;

fn nearest(x: f32) -> Result<i32, String> {
    if !x.is_finite() || x.abs() > 4_194_303.0 {
        return Err("GGML quantization rounding overflow".into());
    }
    Ok((((x + 12_582_912.0).to_bits() & 0x007f_ffff) as i32) - 0x0040_0000)
}

fn half_at(bytes: &[u8], i: usize) -> Result<f32, String> {
    finite(f16::from_bits(u16::from_le_bytes([bytes[i], bytes[i + 1]])).to_f32())
}

fn scale_min(j: usize, q: &[u8]) -> (u8, u8) {
    if j < 4 {
        (q[j] & 63, q[j + 4] & 63)
    } else {
        (
            (q[j + 4] & 15) | ((q[j - 4] >> 6) << 4),
            (q[j + 4] >> 4) | ((q[j] >> 6) << 4),
        )
    }
}

pub(super) fn decode(block: &[u8], dtype: u32) -> Result<[f32; 256], String> {
    let mut out = [0.0; 256];
    match dtype {
        12 if block.len() == 144 => {
            let d = half_at(block, 0)?;
            let m = half_at(block, 2)?;
            for group in 0..8 {
                let (sc, mn) = scale_min(group, &block[4..16]);
                let ds = d * sc as f32;
                let ms = m * mn as f32;
                for l in 0..32 {
                    let q = block[16 + (group / 2) * 32 + l];
                    let q = if group % 2 == 0 { q & 15 } else { q >> 4 };
                    out[group * 32 + l] = ds * q as f32 - ms;
                }
            }
        }
        14 if block.len() == 210 => {
            let d = half_at(block, 208)?;
            for i in 0..256 {
                let n = i / 128;
                let j = i % 128;
                let l = j % 32;
                let quarter = j / 32;
                let low = block[n * 64 + (quarter % 2) * 32 + l];
                let low = if quarter < 2 { low & 15 } else { low >> 4 };
                let high = (block[128 + n * 32 + l] >> (2 * quarter)) & 3;
                let q = (low | (high << 4)) as i32 - 32;
                out[i] = d * (block[192 + i / 16] as i8 as f32) * q as f32;
            }
        }
        _ => return Err("invalid K-quant block".into()),
    }
    Ok(out)
}

// GGML make_qkx2_quants, with the Q4_K reference parameters.
fn affine(x: &[f32], l: &mut [u8]) -> Result<(f32, f32), String> {
    let mut w = [0.0; 32];
    let mut sum_w = 0.0;
    let mut sum_x = 0.0;
    for &v in x {
        sum_w += v * v;
    }
    let av = (sum_w / 32.0).sqrt();
    sum_w = 0.0;
    let mut min = x[0];
    let mut max = x[0];
    for i in 0..32 {
        w[i] = av + x[i].abs();
        sum_w += w[i];
        sum_x += w[i] * x[i];
        if x[i] < min {
            min = x[i];
        }
        if x[i] > max {
            max = x[i];
        }
    }
    if min > 0.0 {
        min = 0.0;
    }
    if max == min {
        l.fill(0);
        return Ok((0.0, -min));
    }
    let mut iscale = 15.0 / (max - min);
    let mut scale = 1.0 / iscale;
    let mut best = 0.0;
    for i in 0..32 {
        l[i] = nearest(iscale * (x[i] - min))?.clamp(0, 15) as u8;
        let diff = scale * l[i] as f32 + min - x[i];
        best += w[i] * (diff * diff);
    }
    let mut aux = [0u8; 32];
    for step in 0..=20 {
        iscale = (-1.0 + 0.1 * step as f32 + 15.0) / (max - min);
        let (mut sl, mut sl2, mut sxl) = (0.0, 0.0, 0.0);
        for i in 0..32 {
            let v = nearest(iscale * (x[i] - min))?.clamp(0, 15);
            aux[i] = v as u8;
            let v = v as f32;
            sl += w[i] * v;
            sl2 += w[i] * v * v;
            sxl += w[i] * v * x[i];
        }
        let d = sum_w * sl2 - sl * sl;
        if d > 0.0 {
            let mut s = (sum_w * sxl - sum_x * sl) / d;
            let mut m = (sl2 * sum_x - sl * sxl) / d;
            if m > 0.0 {
                m = 0.0;
                s = sxl / sl2;
            }
            let mut err = 0.0;
            for i in 0..32 {
                let diff = s * aux[i] as f32 + m - x[i];
                err += w[i] * (diff * diff);
            }
            if err < best {
                l.copy_from_slice(&aux);
                best = err;
                scale = s;
                min = m;
            }
        }
    }
    Ok((finite(scale)?, finite(-min)?))
}

fn symmetric(x: &[f32], l: &mut [u8]) -> Result<f32, String> {
    let mut max = 0.0_f32;
    for &v in x {
        if v.abs() > max.abs() {
            max = v;
        }
    }
    if max.abs() < EPS {
        l.fill(0);
        return Ok(0.0);
    }
    let mut inv = -32.0 / max;
    let (mut lx, mut l2) = (0.0, 0.0);
    for i in 0..16 {
        let q = nearest(inv * x[i])?.clamp(-32, 31);
        l[i] = (q + 32) as u8;
        let w = x[i] * x[i];
        lx += w * x[i] * q as f32;
        l2 += w * q as f32 * q as f32;
    }
    let mut scale = if l2 != 0.0 { lx / l2 } else { 0.0 };
    let mut best = scale * lx;
    for step in -9..=9 {
        if step == 0 {
            continue;
        }
        inv = -(32.0 + 0.1 * step as f32) / max;
        lx = 0.0;
        l2 = 0.0;
        for &v in x {
            let q = nearest(inv * v)?.clamp(-32, 31) as f32;
            let w = v * v;
            lx += w * v * q;
            l2 += w * q * q;
        }
        if l2 > 0.0 && finite(lx * lx)? > finite(best * l2)? {
            for i in 0..16 {
                l[i] = (nearest(inv * x[i])?.clamp(-32, 31) + 32) as u8;
            }
            scale = lx / l2;
            best = scale * lx;
        }
    }
    finite(scale)
}

fn put_half(block: &mut [u8], at: usize, value: f32) -> Result<f32, String> {
    let h = f16::from_f32(finite(value)?);
    let decoded = finite(h.to_f32())?;
    block[at..at + 2].copy_from_slice(&h.to_bits().to_le_bytes());
    Ok(decoded)
}

pub(super) fn encode(x: &[f32], dtype: u32, block: &mut [u8]) -> Result<(), String> {
    if x.len() != 256
        || super::block_layout(dtype).map(|v| v.1) != Some(block.len())
        || !matches!(dtype, 12 | 14)
    {
        return Err("invalid K-quant block".into());
    }
    for &v in x {
        finite(v)?;
    }
    let mut l = [0u8; 256];
    if dtype == 12 {
        let mut scales = [0.0_f32; 8];
        let mut mins = [0.0_f32; 8];
        let (mut max_scale, mut max_min) = (0.0_f32, 0.0_f32);
        for j in 0..8 {
            let (s, m) = affine(&x[j * 32..j * 32 + 32], &mut l[j * 32..j * 32 + 32])?;
            scales[j] = s;
            mins[j] = m;
            // GGML keeps +0 on ties. f32::max can select -0 and change the FP16 header.
            if s > max_scale {
                max_scale = s;
            }
            if m > max_min {
                max_min = m;
            }
        }
        let inv_s = if max_scale > 0.0 {
            63.0 / max_scale
        } else {
            0.0
        };
        let inv_m = if max_min > 0.0 { 63.0 / max_min } else { 0.0 };
        block[4..16].fill(0);
        for j in 0..8 {
            let s = nearest(inv_s * scales[j])?.clamp(0, 63) as u8;
            let m = nearest(inv_m * mins[j])?.clamp(0, 63) as u8;
            if j < 4 {
                block[4 + j] = s;
                block[8 + j] = m;
            } else {
                block[4 + j + 4] = (s & 15) | ((m & 15) << 4);
                block[4 + j - 4] |= (s >> 4) << 6;
                block[4 + j] |= (m >> 4) << 6;
            }
        }
        let d = put_half(block, 0, max_scale / 63.0)?;
        let dm = put_half(block, 2, max_min / 63.0)?;
        for j in 0..8 {
            let (s, m) = scale_min(j, &block[4..16]);
            let d = d * s as f32;
            if d == 0.0 {
                continue;
            }
            let m = dm * m as f32;
            for i in j * 32..j * 32 + 32 {
                l[i] = nearest((x[i] + m) / d)?.clamp(0, 15) as u8;
            }
        }
        for j in 0..4 {
            for i in 0..32 {
                block[16 + j * 32 + i] = l[j * 64 + i] | (l[j * 64 + 32 + i] << 4);
            }
        }
    } else {
        let mut scales = [0.0_f32; 16];
        let mut max_scale = 0.0_f32;
        for j in 0..16 {
            scales[j] = symmetric(&x[j * 16..j * 16 + 16], &mut l[j * 16..j * 16 + 16])?;
            if scales[j].abs() > max_scale.abs() {
                max_scale = scales[j];
            }
        }
        if max_scale.abs() < EPS {
            block.fill(0);
            return Ok(());
        }
        let inv = -128.0 / max_scale;
        let d = put_half(block, 208, 1.0 / inv)?;
        for j in 0..16 {
            let s = nearest(inv * scales[j])?.min(127);
            if s < -128 {
                return Err("Q6_K scale overflow".into());
            }
            block[192 + j] = s as i8 as u8;
            let ds = d * s as f32;
            if ds == 0.0 {
                continue;
            }
            for i in j * 16..j * 16 + 16 {
                l[i] = (nearest(x[i] / ds)?.clamp(-32, 31) + 32) as u8;
            }
        }
        for n in 0..2 {
            for i in 0..32 {
                let a = l[n * 128 + i];
                let b = l[n * 128 + i + 32];
                let c = l[n * 128 + i + 64];
                let d = l[n * 128 + i + 96];
                block[n * 64 + i] = (a & 15) | ((c & 15) << 4);
                block[n * 64 + 32 + i] = (b & 15) | ((d & 15) << 4);
                block[128 + n * 32 + i] =
                    (a >> 4) | ((b >> 4) << 2) | ((c >> 4) << 4) | ((d >> 4) << 6);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hash(bytes: impl IntoIterator<Item = u8>) -> u64 {
        bytes.into_iter().fold(0xcbf29ce484222325, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
        })
    }

    // FNV-1a of the reference block and little-endian dequantized F32 bytes.
    // Generated with ggml-base.dll quantize_row_q{4,6}_K_ref and
    // dequantize_row_q{4,6}_K on 256-element vectors.
    #[test]
    fn ggml_reference_vectors() {
        let vectors = [
            (
                "zero",
                0xec32669a74fcae65,
                0x51d88627df287325,
                0x51d8f4040b006a2d,
                0x151ff59c7f287325,
            ),
            (
                "positive",
                0x9a2643be5292a867,
                0xbff085dc81596b25,
                0xc0c3893bba5691c9,
                0x1df1c4da6d674b25,
            ),
            (
                "negative",
                0x8d52b3e3e8590965,
                0xd5ab35d6bd624d25,
                0xc0c3093bba55b849,
                0xcf7ac16be8874b25,
            ),
            (
                "ramp",
                0xceeb0f6ec52f0c4f,
                0xbd70eabaa022fc33,
                0xf0c4db22aadae2bb,
                0x03950d92eb53be90,
            ),
            (
                "alternating",
                0x7aa8d94ab12e164b,
                0x08515653276a803c,
                0x6eea6587a77196dc,
                0xcce334777b77c44f,
            ),
            (
                "sparse",
                0x4fa1b01667d7964b,
                0x755a490f82365104,
                0x2a10168472b3c537,
                0x0ec98f672823bffe2,
            ),
            (
                "lcg",
                0x37751ed57016ccd1,
                0xf0e7303c08aae04d,
                0x256eaa6d57cd30e0,
                0xda45c504aeaa0a84,
            ),
            (
                "small",
                0xa3270a600114e0f6,
                0x23f2268520179d25,
                0x2690c8196dd07f93,
                0x531e41f0cc841ca5,
            ),
        ];
        for (name, q4, d4, q6, d6) in vectors {
            let mut state = 123456789_u32;
            let mut x = [0.0; 256];
            for (i, v) in x.iter_mut().enumerate() {
                *v = match name {
                    "zero" => 0.0,
                    "positive" => 1.0,
                    "negative" => -1.0,
                    "ramp" => (i as f32 - 128.0) / 64.0,
                    "alternating" => (if i % 2 == 1 { -1.0 } else { 1.0 }) * (i % 17) as f32 / 16.0,
                    "sparse" => {
                        if i == 3 {
                            3.25
                        } else if i == 127 {
                            -2.5
                        } else {
                            0.0
                        }
                    }
                    "lcg" => {
                        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                        ((state >> 16) as f32 - 32768.0) / 8192.0
                    }
                    "small" => ((i % 19) as f32 - 9.0) / 1048576.0,
                    _ => unreachable!(),
                };
            }
            for (dtype, size, expected_q, expected_d) in [(12, 144, q4, d4), (14, 210, q6, d6)] {
                let mut block = vec![0; size];
                encode(&x, dtype, &mut block).unwrap();
                assert_eq!(
                    hash(block.iter().copied()),
                    expected_q,
                    "{name} dtype {dtype} quant"
                );
                let values = decode(&block, dtype).unwrap();
                assert_eq!(
                    hash(values.iter().flat_map(|v| v.to_le_bytes())),
                    expected_d,
                    "{name} dtype {dtype} dequant"
                );
            }
        }
    }

    #[test]
    fn ggml_reference_seeded_blocks() {
        // Aggregate FNV-1a of 128 reference blocks at different powers of two.
        for (dtype, size, quant_hash, dequant_hash) in [
            (12, 144, 0xec4582b0043a84f6, 0xefc17dc551cff3c4),
            (14, 210, 0x0678621c3f3c828e, 0x57883d7819ef9fd2),
        ] {
            let mut state = 987654321_u32;
            let mut quant_bytes = Vec::new();
            let mut dequant_bytes = Vec::new();
            for n in 0..128 {
                let mut x = [0.0; 256];
                for value in &mut x {
                    state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                    let v = ((state >> 16) as f32 - 32768.0) / 32768.0;
                    *value = if n % 7 == 0 {
                        0.0
                    } else {
                        v * 2.0_f32.powi(n % 17 - 12)
                    };
                }
                let mut block = vec![0; size];
                encode(&x, dtype, &mut block).unwrap();
                quant_bytes.extend_from_slice(&block);
                for v in decode(&block, dtype).unwrap() {
                    dequant_bytes.extend(v.to_le_bytes());
                }
            }
            assert_eq!(hash(quant_bytes), quant_hash, "dtype {dtype} quant");
            assert_eq!(hash(dequant_bytes), dequant_hash, "dtype {dtype} dequant");
        }
    }

    #[test]
    fn q4_zero_header_is_independent_of_input_zero_signs() {
        for x in [
            [0.0; 256],
            [-0.0; 256],
            std::array::from_fn(|i| if i % 2 == 0 { -0.0 } else { 0.0 }),
        ] {
            let mut block = [0xff; 144];
            encode(&x, 12, &mut block).unwrap();
            assert_eq!(block, [0; 144]);
        }
    }

    #[test]
    fn constant_reference_blocks() {
        let x = [1.0; 256];
        let mut q4 = [0u8; 144];
        encode(&x, 12, &mut q4).unwrap();
        assert_eq!(
            &q4[..2],
            &f16::from_f32((1.0 / 15.0) / 63.0).to_bits().to_le_bytes()
        );
        assert_eq!(&q4[2..4], &[0, 0]);
        assert_eq!(&q4[4..8], &[255; 4]);
        assert_eq!(&q4[8..12], &[0; 4]);
        assert_eq!(&q4[12..16], &[15; 4]);
        assert!(q4[16..].iter().all(|&v| v == 255));
        assert!(decode(&q4, 12)
            .unwrap()
            .iter()
            .all(|v| (v - 1.0).abs() < 0.001));

        let mut q6 = [0u8; 210];
        encode(&x, 14, &mut q6).unwrap();
        assert!(q6[..192].iter().all(|&v| v == 0));
        assert_eq!(&q6[192..208], &[128; 16]);
        assert_eq!(
            &q6[208..],
            &f16::from_f32(1.0 / 4096.0).to_bits().to_le_bytes()
        );
        assert_eq!(decode(&q6, 14).unwrap(), x);
    }

    #[test]
    fn mixed_values_roundtrip_and_boundaries() {
        let mut x = [0.0; 256];
        for (i, v) in x.iter_mut().enumerate() {
            *v = ((i as f32 * 0.17).sin() + (i as f32 * 0.31).cos()) * 0.25;
        }
        for (dtype, size) in [(12, 144), (14, 210)] {
            let mut block = vec![0; size];
            encode(&x, dtype, &mut block).unwrap();
            let decoded = decode(&block, dtype).unwrap();
            let err = x
                .iter()
                .zip(decoded)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, f32::max);
            assert!(err < 0.06, "{dtype}: {err}");
            assert!(decode(&block[..size - 1], dtype).is_err());
            assert!(encode(&x[..255], dtype, &mut block).is_err());
            x[0] = f32::NAN;
            assert!(encode(&x, dtype, &mut block).is_err());
            x[0] = 0.25;
        }
        assert!(nearest(f32::INFINITY).is_err());
        assert_eq!(nearest(2.5).unwrap(), 2);
        assert_eq!(nearest(3.5).unwrap(), 4);
    }

    #[test]
    fn rejects_nonfinite_scales_and_unrepresentable_output() {
        for (dtype, size, scale_offset) in [(12, 144, 0), (14, 210, 208)] {
            let mut block = vec![0; size];
            block[scale_offset..scale_offset + 2]
                .copy_from_slice(&f16::INFINITY.to_bits().to_le_bytes());
            assert!(decode(&block, dtype).is_err());
            assert!(encode(&[f32::MAX; 256], dtype, &mut block).is_err());
        }
    }
}
