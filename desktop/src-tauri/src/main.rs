// Консольный сабсистем НАМЕРЕННО (НЕ windows_subsystem="windows"): процесс держит собственную консоль —
// ровно как раньше делал отдельный speech-server.exe. Дочерние консольные процессы (ffmpeg/ffprobe,
// llama-server, roformer-CLI) НАСЛЕДУЮТ эту одну консоль и НЕ открывают своё окно на каждый спавн.
// Это та самая «консоль терминала speech-server», что решала проблему в two-exe сборке. Убирать её
// per-spawn-флагами — костыль, который не ловит спавны из зависимостей; одна консоль ловит всё.

#[cfg(target_os = "linux")]
mod linux_display;

fn main() {
    #[cfg(target_os = "linux")]
    linux_display::configure();

    speech_studio_desktop_lib::run();
}
