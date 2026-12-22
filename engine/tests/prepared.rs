use std::time::{Duration, Instant};
use yuzuriha::{AdaptivePool, Tenant};
use yuzuriha_engine::{Error, JSON_LIMIT, Lookup, PreparedActor, Trust};

#[test]
fn only_reviewed_source_can_be_prepared() {
    assert!(matches!(
        PreparedActor::prepare(Trust::default(), "!"),
        Err(Error::UnsupportedTrust)
    ));
    assert!(matches!(
        PreparedActor::prepare(Trust::Reviewed, "!"),
        Err(Error::Prepare(_))
    ));
    assert!(matches!(
        PreparedActor::prepare(Trust::Reviewed, &" ".repeat(65537)),
        Err(Error::Prepare(_))
    ));
}

#[test]
fn reusing_source_preserves_no_turn_state_or_authority() {
    let actor = PreparedActor::prepare(
        Trust::Reviewed,
        r#"
        export default async function run(ctx) {
            if (globalThis.seen) return "leak";
            globalThis.seen = true;
            if (ctx.input === "big") return "a".repeat(65536);
            if (ctx.input === "fail") throw Error("synthetic");
            if (ctx.input === "tool") return await ctx.tools.lookup("demo");
            return ctx.input;
        }
    "#,
    )
    .unwrap();
    assert_eq!(
        actor.execute_with_heap_guard(Trust::default(), "!", None, Instant::now()),
        Err(Error::UnsupportedTrust)
    );
    let deadline = || Instant::now() + Duration::from_secs(5);
    let run = |input: &str, grant| actor.execute_until(Trust::Reviewed, input, grant, deadline());
    let tenant = Tenant {
        base: 1,
        max: 1,
        weight: 1,
        queue: 0,
        routes: vec![1],
    };
    let pool = AdaptivePool::new(1, vec![1], vec![tenant]).unwrap();
    let empty = pool.snapshot();
    let grant = |value| {
        Lookup::new(
            pool.clone(),
            0,
            0,
            deadline().into(),
            "demo",
            move |_| async move { Ok(value) },
        )
    };
    assert_eq!(
        actor.execute_until(Trust::Untrusted, "!", Some(grant(1)), Instant::now()),
        Err(Error::UnsupportedTrust)
    );
    assert_eq!(
        actor.execute_until(Trust::Reviewed, "!", Some(grant(2)), Instant::now()),
        Err(Error::Deadline)
    );
    assert_eq!(run("!", None), Err(Error::InvalidInput));
    assert_eq!(
        run(&" ".repeat(JSON_LIMIT + 1), None),
        Err(Error::InvalidInput)
    );
    assert_eq!(run("21", None).unwrap(), "21");
    assert_eq!(run(r#""tool""#, Some(grant(41))).unwrap(), "41");
    assert_eq!(run(r#""tool""#, None), Err(Error::Execution));
    assert_eq!(run(r#""fail""#, None), Err(Error::Execution));
    assert_eq!(run(r#""big""#, None), Err(Error::InvalidResult));
    assert_eq!(run(r#""tool""#, Some(grant(42))).unwrap(), "42");
    assert_eq!(pool.snapshot(), empty);
}
