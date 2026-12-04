//! What tests across the crate share.

use std::path::Path;

/// Put at `at` a program that runs `script`, which it finds beside itself.
///
/// Not written as a program: a child forked by another test thread keeps the
/// handle it is written through until it execs, and running it meanwhile fails
/// with ETXTBSY.
#[cfg(unix)]
pub(crate) fn stand_in(at: &Path, script: impl AsRef<[u8]>) {
    let program = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/testing/stand_in.sh");
    std::os::unix::fs::symlink(program, at).unwrap();
    let mut beside = at.as_os_str().to_owned();
    beside.push(".sh");
    std::fs::write(beside, script).unwrap();
}
