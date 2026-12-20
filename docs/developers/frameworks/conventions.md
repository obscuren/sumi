---
title: Framework conventions
description: Design Rust APIs that preserve type identity, scope authority and report recoverable failures.
audience: developers
subsystem: frameworks
topic: conventions
status: draft
order: 30
sources:
  - docs/superpowers/specs/2026-12-20-sumi-frameworks-design.md
  - docs/invariants.md
  - user-std/sumi/Cargo.toml
---

# Framework conventions

Suppose a game embeds a scene in a desktop window. The application passes
a rectangle to the game and the game draws inside it. If both sides agree
on coordinates and units, the developer should be able to pass the same
Rust value all the way through.

## Keep one definition for each shared concept

Re-export the canonical public type. Defining another struct with identical
fields creates a distinct Rust type. Keep distinct types when their meanings
differ, such as floating-point world coordinates and integer pixel bounds.
Make conversions explicit about scale and rounding.

Expose common types through a small `prelude` and keep explicit imports
available. Place specialized APIs in named modules. Keep private types out
of signatures, trait bounds, errors and re-exports. In the proposed Asobi
pilot, game code would import `sumi_asobi::prelude::*`. The entity store
could use `hecs` internally without requiring games to depend on it.

The planned `sumi::asobi` path requires a later feature-gated façade.
Today's `user-std/sumi` is a system client. Frameworks must remain usable
directly and must never import the future façade.

## Follow the dependency direction

The layers in ascending order are system, foundation, multimedia,
application and specialized. A dependency may stay in its layer or point
downward. Check for cycles through internal crates and optional features.

For example, the proposed `AsobiView` adapter belongs on the Asobi side of
the integration. The game framework can enable a UI dependency for embedding.
The UI framework can then host content without knowing about scenes or
entities. An application context can supply shared resources while a scene
context borrows only what the scene needs. Stateless calculations need
neither context.

## Make denial a usable result

Linking a package and declaring a capability grant no authority. Request
access through a scoped context or accept an authorized handle at a lower
level. An unavailable optional feature must leave unrelated features usable.

The following standalone Rust example models an asset preview. The caller
supplies access to an already selected resource as a reader. A missing
reader produces a typed error. If reading fails, the caller can inspect
the original cause. This example uses only the Rust standard library.
The reader models the API boundary. Sumi enforces actual authority.

```rust
use std::{
    fmt,
    io::{self, Read},
};

#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    NoReader,
    ReadFailed(io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoReader => write!(f, "select an asset to enable the preview"),
            Self::ReadFailed(e) => write!(f, "cannot read the asset header: {e}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::NoReader => None,
            Self::ReadFailed(e) => Some(e),
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::ReadFailed(e)
    }
}

pub fn header(reader: Option<&mut dyn Read>) -> Result<[u8; 4]> {
    let mut bytes = [0; 4];
    reader.ok_or(Error::NoReader)?.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn main() -> Result<()> {
    use std::error::Error as _;

    assert!(matches!(header(None), Err(Error::NoReader)));
    let mut short = &b"AB"[..];
    let failure = header(Some(&mut short)).unwrap_err();
    assert!(failure.source().is_some());
    let mut complete = &b"ABCD"[..];
    assert_eq!(header(Some(&mut complete))?, *b"ABCD");
    Ok(())
}
```

Save the snippet as `preview.rs` in a scratch directory. Run
`rustc --edition 2024 preview.rs -o preview && ./preview`. Success is silent.
The assertions exercise all three outcomes. In application code, handle
`NoReader` by offering selection and propagate other failures with `?`.
Keep private implementation causes behind opaque public errors.

## Choose a resource owner

Resolve a game texture in the application's namespace and a built-in fallback
in the framework's namespace. Use an explicit lookup scope, including for
localized assets. Avoid absolute paths and dependence on the working directory.
Small fallbacks can be embedded. Large reusable assets should support sharing.
Keep game caching and streaming decisions in Asobi.

Start with static Rust linking. Use shared resources or existing services
where appropriate. Introducing a dynamic library requires a demonstrated
benefit and a versioned binary interface. Independent builds cannot assume
a stable Rust ABI.

## Evolve the interface deliberately

Version the framework independently of the SDK and OS. Experimental APIs can
change. Preview requires documented breaks. For Stable APIs, provide compiler
warnings, migration guidance and a version when deprecating an item. Retain
it for two full subsequent SDK releases before removal in a major framework
release. Security or correctness exceptions require review. Check old
binaries separately from source compatibility.

See [Creating a Sumi framework](creating-frameworks.md) for admission and the
[framework guide](README.md) for related reading.
