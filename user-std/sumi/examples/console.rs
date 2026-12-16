use sumi::prelude::*;

fn main() {
    let manifest = Manifest::parse(include_bytes!(
        "../../sumi-bundle/fixtures/Notes.app/app.toml"
    ))
    .unwrap();
    println!(
        "{} ({})",
        manifest.application.name, manifest.application.id
    );
}
