use std::io::Read;
use std::path::Path;

use serde::de::DeserializeOwned;

pub(super) fn read(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let reader: Box<dyn Read> = if path.extension().is_some_and(|ext| ext == "gz") {
        Box::new(flate2::read::MultiGzDecoder::new(file))
    } else {
        Box::new(file)
    };
    let mut data = Vec::new();
    reader.take(limit + 1).read_to_end(&mut data).map_err(|e| format!("{}: {e}", path.display()))?;
    if data.len() as u64 > limit {
        return Err(format!("{}: size exceeds {limit}", path.display()));
    }
    Ok(data)
}

pub(super) fn json<T: DeserializeOwned>(path: &Path) -> Result<T, String> {
    serde_json::from_slice(&read(path, 64 << 20)?).map_err(|e| format!("{}: {e}", path.display()))
}

pub(super) struct Table {
    pub width: usize,
    data: Vec<f32>,
}

impl Table {
    pub fn load(path: &Path, rows: usize) -> Result<Self, String> {
        Self::parse(&read(path, 128 << 20)?, rows).map_err(|e| format!("{}: {e}", path.display()))
    }

    // The pinned export is NPY v1, C-contiguous little-endian float32.
    pub(super) fn parse(bytes: &[u8], rows: usize) -> Result<Self, String> {
        if bytes.len() < 10 || &bytes[..8] != b"\x93NUMPY\x01\x00" {
            return Err("invalid NPY v1 signature".into());
        }
        let end = 10 + u16::from_le_bytes([bytes[8], bytes[9]]) as usize;
        let header = std::str::from_utf8(bytes.get(10..end).ok_or("short NPY header")?).map_err(|e| e.to_string())?;
        let shape = header.trim().strip_prefix("{'descr': '<f4', 'fortran_order': False, 'shape': (")
            .and_then(|s| s.strip_suffix("), }"))
            .and_then(|s| s.split_once(", "))
            .ok_or("unsupported NPY dtype, layout or shape")?;
        let width = shape.1.parse::<usize>().map_err(|e| e.to_string())?;
        let payload = &bytes[end..];
        if rows == 0 || shape.0.parse::<usize>() != Ok(rows) || !(1..=4096).contains(&width)
            || rows.checked_mul(width * 4) != Some(payload.len())
        {
            return Err("invalid NPY dimensions or payload".into());
        }
        let data: Vec<_> = payload.chunks_exact(4).map(|chunk| f32::from_le_bytes(chunk.try_into().unwrap())).collect();
        if data.iter().any(|x| !x.is_finite()) {
            return Err("non-finite NPY embedding".into());
        }
        Ok(Self { width, data })
    }

    pub fn row(&self, index: usize) -> &[f32] {
        &self.data[index * self.width..(index + 1) * self.width]
    }
}

#[test]
fn ru2_context_table_rejects_pickle_bad_dimensions_and_nan() {
    let mut bytes = b"\x93NUMPY\x01\x00\0\0{'descr': '<f4', 'fortran_order': False, 'shape': (1, 1), }\n".to_vec();
    let length = (bytes.len() - 10) as u16;
    bytes[8..10].copy_from_slice(&length.to_le_bytes());
    bytes.extend(1.5f32.to_le_bytes());
    assert_eq!(Table::parse(&bytes, 1).unwrap().row(0), &[1.5]);
    assert!(Table::parse(&bytes, 2).is_err());
    for n in 0..bytes.len() {
        assert!(Table::parse(&bytes[..n], 1).is_err());
    }
    let mut object = bytes.clone();
    let pos = object.iter().position(|b| *b == b'<').unwrap();
    object[pos..pos+3].copy_from_slice(b"|O8");
    assert!(Table::parse(&object, 1).is_err());
    bytes.truncate(10 + length as usize);
    bytes.extend(f32::NAN.to_le_bytes());
    assert!(Table::parse(&bytes, 1).is_err());
}
