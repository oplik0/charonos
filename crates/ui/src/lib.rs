//! Monochrome e-paper UI. Screen functions replace a frame, except for the
//! key help and toast overlays. All text is borrowed and drawn without a heap.
#![no_std]
#![forbid(unsafe_code)]

mod frame;
mod qr;
mod rim;
mod screens;
mod text;

pub use frame::{Frame, HEIGHT, STRIDE, WIDTH};
pub use qr::{Qr, VCard, qr, vcard};
pub use screens::*;
pub use text::{Align, Font, Text};

#[cfg(any(test, feature = "samples"))]
pub mod samples;

#[cfg(test)]
extern crate std;

#[cfg(test)]
mod tests {
    use std::{env, format, fs, path::Path};

    #[test]
    fn screen_snapshots() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots");
        let update = env::var("UPDATE_SNAPSHOTS").as_deref() == Ok("1");
        if update {
            fs::create_dir_all(&dir).unwrap();
        }
        super::samples::render(|name, frame| {
            let path = dir.join(format!("{name}.bin"));
            if update {
                fs::write(&path, frame.bytes()).unwrap();
            } else {
                let expected = fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
                assert!(expected == frame.bytes(), "{name} no longer matches {}", path.display());
            }
        });
    }
}
