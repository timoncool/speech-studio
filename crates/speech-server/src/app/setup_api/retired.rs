// Exact uncompressed files from Speech Studio v0.1.0 through v0.2.4. Never remove by directory name.
const PINS: &[(&str, u64, &str)] = &[
    ("higgs-engine/audiocpp_engine.dll", 129_390_080, "c3608613bd54bdd41c85cc90412d4add67b928b07b32be24f26d91cb9626f46d"),
    ("higgs-engine/libaudiocpp_engine.so", 136_774_464, "dae7b29111acf1e564f9afa541b2a4d360ba2cd6fc60eb4d5b8bdb9c04d722f6"),
    ("silero-vad/silero_vad.onnx", 2_327_524, "1a153a22f4509e292a94e67d6f9b85e8deb25b4988682b7e174c65279d8788e3"),
    ("tdt-ultra-int8/config.json", 97, "666903c76b9798caf2c210afd4f6cd60b08a8dbf9800ec8d7a3bc0d2148ac466"),
    ("tdt-ultra-int8/decoder_joint-model.int8.onnx", 18_202_004, "2276a335d4c8dc48686e931475a634595954956427d485830e1214c0d1a18d07"),
    ("tdt-ultra-int8/encoder-model.int8.onnx", 652_183_214, "46e78f85f1ae43b43bd359889c966da5c7ca401df60a42eeffc2e7699b357ba6"),
    ("tdt-ultra-int8/nemo128.onnx", 139_764, "a9fde1486ebfcc08f328d75ad4610c67835fea58c73ba57e3209a6f6cf019e9f"),
    ("tdt-ultra-int8/vocab.txt", 93_939, "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d"),
    ("tdt/config.json", 97, "666903c76b9798caf2c210afd4f6cd60b08a8dbf9800ec8d7a3bc0d2148ac466"),
    ("tdt/decoder_joint-model.int8.onnx", 18_202_004, "eea7483ee3d1a30375daedc8ed83e3960c91b098812127a0d99d1c8977667a70"),
    ("tdt/encoder-model.int8.onnx", 652_183_999, "6139d2fa7e1b086097b277c7149725edbab89cc7c7ae64b23c741be4055aff09"),
    ("tdt/nemo128.onnx", 139_764, "a9fde1486ebfcc08f328d75ad4610c67835fea58c73ba57e3209a6f6cf019e9f"),
    ("tdt/vocab.txt", 93_939, "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d"),
    ("whisper/faster-whisper-base/config.json", 2_309, "56a6d8110d311f19c8f0471e562832c7527f146b567275bfca59fcf7c184da9a"),
    ("whisper/faster-whisper-base/model.bin", 145_217_532, "d01c3014881c9c6f3133c182f3d2887eb6ca1c789a7538c5c007196857a0a6a9"),
    ("whisper/faster-whisper-base/tokenizer.json", 2_203_239, "fb7b63191e9bb045082c79fd742a3106a12c99513ab30df4a0d47fa6cb6fd0ab"),
    ("whisper/faster-whisper-base/vocabulary.txt", 459_861, "34ce3fe1c5041027b3f8d42912270993f986dbc4bb34cf27f951e34a1e453913"),
    ("whisper/faster-whisper-large-v3-turbo/config.json", 2_263, "b0253ea6c0d3bea6b1e19e91a02acfd3b53f4467362efcb5a3e6b16c9b3a9b7e"),
    ("whisper/faster-whisper-large-v3-turbo/model.bin", 1_617_884_929, "e76620f83d5f5b69efd3d87e3dc180c1bd21df9fbebacfd4335e5e1efcc018da"),
    ("whisper/faster-whisper-large-v3-turbo/preprocessor_config.json", 340, "7ccc62c6f2765af1f3b46c00c9b5894426835a05021c8b9c01eecb6dfb542711"),
    ("whisper/faster-whisper-large-v3-turbo/tokenizer.json", 2_710_337, "297b13372ac43916285644fb9687add3cc62ee2a1adb60da3dc25cc94c1871fd"),
    ("whisper/faster-whisper-large-v3-turbo/vocabulary.json", 1_068_114, "c69260f2ab26d659b7c398f9a2b2b48ed0df16c3b47d7326782fd9cba71690c1"),
    ("whisper/faster-whisper-large-v3/config.json", 2_394, "a9306624f5ec14270a014b647e5c316b6e03a662c369758d1b90697a7b0655b9"),
    ("whisper/faster-whisper-large-v3/model.bin", 3_087_284_237, "69f74147e3334731bc3a76048724833325d2ec74642fb52620eda87352e3d4f1"),
    ("whisper/faster-whisper-large-v3/preprocessor_config.json", 340, "7ccc62c6f2765af1f3b46c00c9b5894426835a05021c8b9c01eecb6dfb542711"),
    ("whisper/faster-whisper-large-v3/tokenizer.json", 2_480_617, "6d8cbd7cd0d8d5815e478dac67b85a26bbe77c1f5e0c6d76d1ce2abc0e5f21ca"),
    ("whisper/faster-whisper-large-v3/vocabulary.json", 1_068_114, "c69260f2ab26d659b7c398f9a2b2b48ed0df16c3b47d7326782fd9cba71690c1"),
    ("whisper/faster-whisper-medium/config.json", 2_257, "3622a2ddc41ec0e0fd4e68c13c6830f03b90c38d89aaad184de02c8c642cf807"),
    ("whisper/faster-whisper-medium/model.bin", 1_527_906_378, "9b45e1009dcc4ab601eff815b61d80e60ce3fd8c74c1a14f4a282258286b51ae"),
    ("whisper/faster-whisper-medium/tokenizer.json", 2_203_239, "fb7b63191e9bb045082c79fd742a3106a12c99513ab30df4a0d47fa6cb6fd0ab"),
    ("whisper/faster-whisper-medium/vocabulary.txt", 459_861, "34ce3fe1c5041027b3f8d42912270993f986dbc4bb34cf27f951e34a1e453913"),
    ("whisper/faster-whisper-small/config.json", 2_370, "b55496ac7940a7ae47d2c01eab40edfd8701feec1229d9cce3b40014383fb828"),
    ("whisper/faster-whisper-small/model.bin", 483_546_902, "3e305921506d8872816023e4c273e75d2419fb89b24da97b4fe7bce14170d671"),
    ("whisper/faster-whisper-small/tokenizer.json", 2_203_239, "fb7b63191e9bb045082c79fd742a3106a12c99513ab30df4a0d47fa6cb6fd0ab"),
    ("whisper/faster-whisper-small/vocabulary.txt", 459_861, "34ce3fe1c5041027b3f8d42912270993f986dbc4bb34cf27f951e34a1e453913"),
    ("whisper/faster-whisper-tiny/config.json", 2_249, "a73a28cdfe1c43ccc7202fa333d1f89c202477271407ae9a7f19afa52039cac8"),
    ("whisper/faster-whisper-tiny/model.bin", 75_538_270, "dcb76c6586fc06cbdac6dd21f14cfd129cc4cdd9dce19bf4ffa62e59cbe6e6d1"),
    ("whisper/faster-whisper-tiny/tokenizer.json", 2_203_239, "fb7b63191e9bb045082c79fd742a3106a12c99513ab30df4a0d47fa6cb6fd0ab"),
    ("whisper/faster-whisper-tiny/vocabulary.txt", 459_861, "34ce3fe1c5041027b3f8d42912270993f986dbc4bb34cf27f951e34a1e453913"),
];

use std::{fs, path::Path};
use crate::{app, setup::DlError};
use serde_json::{json, Value};

fn regular(path: &Path, dir: bool) -> bool {
    let Ok(m) = path.symlink_metadata() else { return false };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 { return false; }
    }
    #[cfg(unix)]
    if !dir && std::os::unix::fs::MetadataExt::nlink(&m) != 1 { return false; }
    if dir { m.is_dir() } else { m.is_file() }
}

fn verified(root: &Path, rel: &str, size: u64, pin: &str) -> bool {
    let path = root.join(rel);
    if !regular(root, true) || !regular(&path, false)
        || !path.metadata().is_ok_and(|m| m.len() == size) { return false; }
    let mut parent = path.parent();
    while let Some(dir) = parent {
        if dir == root { break; }
        if !regular(dir, true) { return false; }
        parent = dir.parent();
    }
    parent == Some(root) && speech_setup::sha256_file(&path, &|| false)
        .is_ok_and(|got| got.as_deref() == Some(pin))
}

pub(super) fn list(root: &Path) -> Vec<Value> {
    PINS.iter().filter(|&&(path, size, hash)| verified(root, path, size, hash))
        .map(|&(path, size, _)| json!({"path":path, "size":size})).collect()
}

fn prune(root: &Path, pins: &[(&str,u64,&str)], approved: &[String]) -> Result<u64, DlError> {
    if approved.is_empty() || approved.iter().any(|name| !pins.iter().any(|p| p.0 == name)) {
        return Err(DlError::new("invalid_request","Unknown retired file"));
    }
    let mut freed = 0;
    for &(rel,size,hash) in pins {
        if !approved.iter().any(|s| s == rel) || !verified(root,rel,size,hash) { continue; }
        fs::remove_file(root.join(rel))?;
        freed += size;
    }
    Ok(freed)
}

pub(super) fn finish(dl: &app::Downloads, root: &Path, approved: &[String]) -> Result<u64, DlError> {
    let _mutation = dl.begin_mutation(None)?;
    let _permit = crate::model_storage::writer(root)?;
    let models = app::models_root(root);
    if !app::engine_setup::status_for(root, &models, &(dl.catalog)(), false).ready {
        return Err(DlError::new("not_installed", "Complete installation first"));
    }
    prune(&models, PINS, approved)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retired_only_exact_approved_files_after_rechecking() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        fs::write(root.join("old"), b"old").unwrap();
        fs::write(root.join("mine"), b"old").unwrap();
        let hash = speech_setup::sha256_file(&root.join("old"), &|| false).unwrap().unwrap();
        let pins = [("old",3,hash.as_str()), ("mine",3,hash.as_str())];
        let plan = ["old".to_owned()];
        assert!(prune(root,&pins,&["../old".into()]).is_err());
        fs::write(root.join("old"), b"new").unwrap();
        assert_eq!(prune(root,&pins,&plan).unwrap(),0);
        assert_eq!(fs::read(root.join("old")).unwrap(), b"new");
        fs::write(root.join("old"), b"old").unwrap();
        assert_eq!(prune(root,&pins,&plan).unwrap(),3);
        assert!(root.join("mine").exists());
        assert_eq!(prune(root,&pins,&plan).unwrap(),0);
    }
}
