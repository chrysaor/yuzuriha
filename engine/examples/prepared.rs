//! Reuse the reviewed module, with fresh state and authority on every turn.
use std::time::{Duration, Instant};
use yuzuriha_engine::{PreparedActor, Trust};

fn main() -> Result<(), yuzuriha_engine::Error> {
    let actor = PreparedActor::prepare(Trust::Reviewed, include_str!("double.ts"))?;
    for (input, expected) in [("21", "42"), ("8", "16")] {
        let deadline = Instant::now() + Duration::from_secs(5);
        let output = actor.execute_until(Trust::Reviewed, input, None, deadline)?;
        assert_eq!(output, expected);
        println!("{output}");
    }
    Ok(())
}
