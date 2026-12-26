//! Read the export identity and VS_FIXEDFILEINFO from the same bytes as the file digest.
pub(super) type Version = [u16; 4];

type Parsed<T> = Result<T, &'static str>;

fn bytes(data: &[u8], offset: usize, len: usize) -> Parsed<&[u8]> {
    data.get(offset..offset + len).ok_or("усечённая таблица PE")
}

fn word(data: &[u8], offset: usize) -> Parsed<u16> {
    Ok(u16::from_le_bytes(bytes(data, offset, 2)?.try_into().unwrap()))
}

fn dword(data: &[u8], offset: usize) -> Parsed<usize> {
    Ok(u32::from_le_bytes(bytes(data, offset, 4)?.try_into().unwrap()) as usize)
}

// Resource directory offsets are relative to the root, but the final data entry contains an RVA.
fn resource(root: &[u8], at: usize, id: Option<usize>, directory: bool) -> Parsed<usize> {
    let named = word(root, at + 12)? as usize;
    let ids = word(root, at + 14)? as usize;
    let entries = bytes(root, at + 16 + named * 8, ids * 8)?;
    for entry in entries.chunks_exact(8) {
        let key = dword(entry, 0)?;
        if id.is_none() || id == Some(key) {
            let target = dword(entry, 4)?;
            if (target & 0x8000_0000 != 0) != directory {
                return Err("неверный уровень ресурса VERSION");
            }
            return Ok(target & 0x7fff_ffff);
        }
    }
    Err("нет ресурса VERSION")
}

pub(super) fn read(data: &[u8], name: &str) -> Parsed<Version> {
    let pe = dword(data, 0x3c)?;
    if !data.starts_with(b"MZ") || pe < 64 || bytes(data, pe, 4)? != b"PE\0\0" {
        return Err("неверная сигнатура PE");
    }
    let count = word(data, pe + 6)? as usize;
    let header = bytes(data, pe + 24, word(data, pe + 20)? as usize)?;
    if word(data, pe + 4)? != 0x8664 || word(header, 0)? != 0x20b
        || word(data, pe + 22)? & 0x2002 != 0x2002 || !(1..=96).contains(&count)
    {
        return Err("ожидалась DLL x64 PE32+");
    }
    let directories = dword(header, 108)?;
    if directories < 3 || 112 + directories * 8 > header.len() {
        return Err("неверная таблица каталогов PE");
    }
    let sections = bytes(data, pe + 24 + header.len(), count * 40)?;
    for section in sections.chunks_exact(40) {
        bytes(data, dword(section, 20)?, dword(section, 16)?)?;
    }
    let map = |rva: usize, len: usize| {
        for section in sections.chunks_exact(40) {
            if let Some(offset) = rva.checked_sub(dword(section, 12)?) {
                if offset + len <= dword(section, 16)? {
                    return bytes(data, dword(section, 20)? + offset, len);
                }
            }
        }
        Err("адрес за пределами секций PE")
    };
    let exports = map(dword(header, 112)?, dword(header, 116)?)?;
    let original = map(dword(exports, 12)?, name.len() + 1)?;
    if !original[..name.len()].eq_ignore_ascii_case(name.as_bytes()) || original[name.len()] != 0 {
        return Err("имя в таблице экспорта не совпадает с именем DLL");
    }
    let root = map(dword(header, 128)?, dword(header, 132)?)?;
    let versions = resource(root, 0, Some(16), true)?;
    let languages = resource(root, versions, Some(1), true)?;
    let entry = resource(root, languages, None, false)?;
    let block = map(dword(root, entry)?, dword(root, entry + 4)?)?;
    let block = bytes(block, 0, word(block, 0)? as usize)?;
    if word(block, 2)? != 52 || word(block, 4)? != 0
        || !bytes(block, 6, 32)?.chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .eq("VS_VERSION_INFO\0".encode_utf16())
    {
        return Err("неверный VS_VERSION_INFO");
    }
    let fixed = bytes(block, 40, 52)?;
    if dword(fixed, 0)? != 0xfeef04bd || dword(fixed, 36)? != 2 {
        return Err("неверный VS_FIXEDFILEINFO DLL");
    }
    let version = [word(fixed, 10)?, word(fixed, 8)?, word(fixed, 14)?, word(fixed, 12)?];
    if version[0] != 14 {
        return Err("несовместимая версия VC++ (нужна 14.x)");
    }
    Ok(version)
}

#[cfg(test)]
pub(super) fn fixture(name: &str, version: Version) -> Vec<u8> {
    let mut data = vec![0; 0x600];
    let mut put = |at: usize, value: u32| data[at..at + 4].copy_from_slice(&value.to_le_bytes());
    put(0, 0x5a4d);
    put(0x3c, 0x80);
    put(0x80, 0x4550);
    put(0x84, 0x00018664);
    put(0x94, 0x200200f0);
    put(0x98, 0x20b);
    put(0x98 + 108, 16);
    put(0x98 + 112, 0x1000);
    put(0x98 + 116, 0x60);
    put(0x98 + 128, 0x1100);
    put(0x98 + 132, 0x200);
    put(0x188 + 12, 0x1000);
    put(0x188 + 16, 0x400);
    put(0x188 + 20, 0x200);
    put(0x20c, 0x1030);
    for (at, id, next) in [(0x300, 16, 0x80000020), (0x320, 1, 0x80000040), (0x340, 1033, 0x60)] {
        put(at + 12, 1 << 16);
        put(at + 16, id);
        put(at + 20, next);
    }
    put(0x360, 0x1200);
    put(0x364, 92);
    put(0x400, (52 << 16) | 92);
    put(0x428, 0xfeef04bd);
    put(0x428 + 36, 2);
    put(0x430, (version[0] as u32) << 16 | version[1] as u32);
    put(0x434, (version[2] as u32) << 16 | version[3] as u32);
    data[0x230..0x230 + name.len()].copy_from_slice(name.as_bytes());
    for (i, unit) in "VS_VERSION_INFO".encode_utf16().enumerate() {
        data[0x406 + i * 2..0x408 + i * 2].copy_from_slice(&unit.to_le_bytes());
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAME: &str = "MSVCP140.dll";

    #[test]
    fn reads_numeric_file_version_and_export_identity() {
        let old = fixture(NAME, [14, 9, 65535, 5]);
        let new = fixture(NAME, [14, 10, 1, 0]);
        assert_eq!(read(&old, "msvcp140.DLL").unwrap(), [14, 9, 65535, 5]);
        assert!(read(&new, NAME).unwrap() > read(&old, NAME).unwrap());
        assert!(read(&new, "VCOMP140.dll").is_err());
        assert!(read(&fixture(NAME, [15, 0, 0, 0]), NAME).is_err());
    }

    #[test]
    fn rejects_truncation_invalid_offsets_and_other_architectures() {
        let data = fixture(NAME, [14, 10, 0, 0]);
        for end in 0..data.len() {
            assert!(read(&data[..end], NAME).is_err(), "{end}");
        }
        for (at, value) in [(0x84, 0x14cu16), (0x84, 0xaa64), (0x98, 0x10b), (0x94, 120)] {
            let mut bad = data.clone();
            bad[at..at + 2].copy_from_slice(&value.to_le_bytes());
            assert!(read(&bad, NAME).is_err());
        }
        for at in [0x3c, 0x188 + 20, 0x20c, 0x314, 0x360, 0x428] {
            let mut bad = data.clone();
            bad[at..at + 4].fill(0xff);
            assert!(read(&bad, NAME).is_err());
        }
    }
}
