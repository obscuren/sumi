# Mozilla's certificate authorities in Sumi

`trusted.pem` holds the 121 authorities that Mozilla trusts for websites, as whole certificates.
Every `/sys` image has it as `/sys/share/certs/trusted.pem` (`made_sys_files` in
`xtask/src/image.rs`), where `sumi-tls` reads it (phase 12, design §5.1).

- Source: the crate `webpki-roots` 1.0.9 from crates.io, sha256
  `7dcd9d09a39985f5344844e66b0c530a33843579125f23e21e9f0f220850f22a` (the index's checksum, also in
  `user-std/Cargo.lock`), upstream commit `0a553dbc8b3f18ea05c4f881cffa3f2d005d0d30` of
  https://github.com/rustls/webpki-roots. It comes from Mozilla's published list, through
  https://www.ccadb.org.
- Licence: CDLA-Permissive-2.0, see `LICENSE` (kept as in the crate). It asks that its text comes
  with the data, so every `/sys` image has it beside the file, as `/sys/share/certs/LICENSE`.

## The file

Lines that start with `#` are for people. Before each certificate are its subject (`# Name:`) and
the SHA-256 of the certificate (`# SHA-256:`).

`Names: .tr` is for the program: the next certificate is trusted for names under `.tr` only. Mozilla
limits one authority so, TUBITAK, and the certificate itself does not say it.

Mozilla can also stop trusting what an authority issues after a certain day. The crate has no
place for such a day, so neither the file nor Sumi knows it.

## Writing it

`trusted.pem` is written by a program and never by hand. From the root of the repository, on the Mac:

    cargo run --offline --manifest-path user-std/Cargo.toml -p sumi-tls --example write_trusted

It takes the certificates from the crate's source, where they are comments, and the limits from its
code. The same version gives the same file, byte for byte. A limit of another kind than one name
stops it: then `Names:`, and the library that reads it, must first learn to say more.

## Checking it

    cargo test --offline --manifest-path user-std/Cargo.toml -p sumi-tls --test trusted_file

The whole file is as the program that wrote it would write it again. Each certificate has the
SHA-256 beside it, and all of them together, with the limit, are exactly the authorities in the
crate's code.

## Updating

1. Set the new version of `webpki-roots` in `user-std/sumi-tls/Cargo.toml` (`[dev-dependencies]`),
   and let Cargo change `user-std/Cargo.lock`. Cargo checks a crate's sha256
   only when it downloads it. So compare both by hand, with V the version. The first line must
   print the checksum in `user-std/Cargo.lock`, the second nothing:

       shasum -a 256 ~/.cargo/registry/cache/*/webpki-roots-V.crate
       tar -xOf ~/.cargo/registry/cache/*/webpki-roots-V.crate webpki-roots-V/src/lib.rs | cmp - ~/.cargo/registry/src/*/webpki-roots-V/src/lib.rs

2. Write the file and read `git diff` on it: which authorities came, went or got a limit.
3. Set the numbers in `user-std/sumi-tls/tests/trusted_file.rs`, if they changed, and run the
   tests. If a new certificate limits names by itself, the crate's list leaves that out and the
   test says the two differ: then the test must learn to allow it, and writing the file again does
   not help.
4. Copy the crate's `LICENSE`, and set the version, the checksum, the commit and the number of
   authorities here.
