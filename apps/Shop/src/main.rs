#![allow(non_snake_case)]

fn main() -> kami::Result<()> {
    shop::app(5_000).run()
}
