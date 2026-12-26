//! The ids and model files of the audio.cpp server, and the models of its catalogue (`server_models`): CrisperWhisper,
//! GigaAM v4, Higgs, Supertonic 3, Audio8, VoxCPM2, Smart Turn and Qwen3-TTS. Speech Studio and the mod's companion name and
//! find their models here, so a model added in one reaches the other by the same list and the same file names.
//!
//! Each module holds only constants, paths and catalogue entries — the engines that run them (the FFI of qwentts, the
//! synthesis wrappers, the ONNX runtime) stay in the studio that has the devices and the settings.

pub mod acpp;
pub mod audio8;
pub mod catalog;
pub mod prepare;
pub mod qwen;
pub mod supertonic;
pub mod voxcpm;
