//! Emit only the reviewed fixture. No JS engine is linked into this package.
fn main() -> Result<(), yuzuriha_typescript::Error> {
    let module = yuzuriha_typescript::prepare(include_str!("lookup.ts"), Default::default())?;
    print!("{module}");
    Ok(())
}
