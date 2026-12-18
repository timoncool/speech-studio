mod adapter;
mod gguf;
mod math;
mod output;

#[derive(Debug)]
struct Tensor {
    pub name: String,
    pub rows: usize,
    pub cols: usize,
    pub data: Vec<f32>,
}

#[derive(Debug)]
struct Pair {
    pub target: String,
    pub a: Tensor,
    pub b: Tensor,
    pub alpha: f32,
    pub rs: bool,
}

pub use math::Mode;
pub use output::{execute_guarded, execute_with_progress, Options, Stage};

/// A single portable file stem, also used as a directory name by the desktop app.
pub fn validate_name(name: &str) -> bool {
    if !(1..=80).contains(&name.len())
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return false;
    }
    !matches!(
        name.to_ascii_uppercase().as_bytes(),
        b"CON"
            | b"PRN"
            | b"AUX"
            | b"NUL"
            | [b'C', b'O', b'M', b'1'..=b'9']
            | [b'L', b'P', b'T', b'1'..=b'9']
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn portable_names() {
        for name in [
            "",
            "../file",
            "a:b",
            "cOn",
            "NuL",
            "com1",
            "Lpt9",
            "prn",
            "Aux",
            &"a".repeat(81),
        ] {
            assert!(!super::validate_name(name), "{name}");
        }
        for name in ["Com10", "Demo_1-A", &"a".repeat(80)] {
            assert!(super::validate_name(name));
        }
    }
}
