//! `getrandom` 0.2's source on Sumi, which it does not know: the kernel's generator, as Fude
//! does for `getrandom` 0.3 and later (`fude/src/sumi/mod.rs`). `ring` takes every key and nonce
//! from it. A program can have only one such source, so a second one does not link.

use getrandom::Error;

getrandom::register_custom_getrandom!(fill);

fn fill(buf: &mut [u8]) -> Result<(), Error> {
    sumi_sys::random_get(buf).map_err(|_| Error::UNEXPECTED)
}
