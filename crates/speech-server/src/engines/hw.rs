pub use speech_sys::hw::*;

pub fn snapshot() -> HardwareSnapshot {
    speech_sys::hw::snapshot_with(&t!("hw-no-nvidia"))
}
