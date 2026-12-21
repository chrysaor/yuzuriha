//! Run only the reviewed fixture from the repository.
use yuzuriha_engine::{Trust, execute};

fn main() -> Result<(), yuzuriha_engine::Error> {
    let output = execute(Trust::Reviewed, include_str!("double.ts"), "21")?;
    assert_eq!(output, "42");
    println!("{output}");
    Ok(())
}
