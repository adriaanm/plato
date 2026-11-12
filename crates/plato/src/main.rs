mod app;
mod mdns;
mod pairing;

use plato_core::anyhow::Error;
use crate::app::run;

fn main() -> Result<(), Error> {
    // The Kindle backend is an explicit opt-in (see PATCHES.md: not a hardware
    // sniff, deliberately). When it is missing on a Kindle, the first symptom
    // is a library root of /mnt/onboard and an EROFS from the read-only rootfs,
    // which points at the filesystem rather than at the missing variable. This
    // is a diagnostic, not a decision: it never changes behaviour.
    let on_kindle = std::fs::read_to_string("/etc/version.txt")
        .map(|v| v.contains("Kindle 5"))
        .unwrap_or(false);
    if on_kindle && std::env::var("PLATO_DEVICE").map(|v| v.is_empty()).unwrap_or(true) {
        eprintln!("PLATO_DEVICE is not set: Plato will use the KOBO defaults, and the \
                   Kindle paths (library root, frontlight, battery) will be wrong. \
                   Launch through the device launcher, /mnt/us/plato/scripts/plato.sh, \
                   which sets it from /etc/version.txt.");
    }
    run()?;
    Ok(())
}
