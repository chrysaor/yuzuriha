use yuzuriha_engine::{Error, JSON_LIMIT, Trust, execute};

const DOUBLE: &str = include_str!("../examples/double.ts");
const IDENTITY: &str = "export default async function echo(ctx) { return ctx.input; }";

#[test]
fn untrusted_is_denied_before_parsing() {
    assert_eq!(
        execute(Trust::default(), "not valid", "!"),
        Err(Error::UnsupportedTrust)
    );
    assert_eq!(
        execute(Trust::Untrusted, DOUBLE, "21"),
        Err(Error::UnsupportedTrust)
    );
    assert_eq!(
        execute(Trust::Reviewed, DOUBLE, "!"),
        Err(Error::InvalidInput)
    );
    assert_eq!(
        execute(Trust::Reviewed, DOUBLE, &" ".repeat(JSON_LIMIT + 1)),
        Err(Error::InvalidInput)
    );
    assert!(matches!(
        execute(Trust::Reviewed, "bad", "null"),
        Err(Error::Prepare(_))
    ));
}

// A single parent owns every V8 worker in this test process.
#[test]
fn reviewed_modules_run_in_fresh_v8_instances() {
    let run = |src: &str| execute(Trust::Reviewed, src, "21");
    assert_eq!(run(DOUBLE).unwrap(), "42");
    let data = r#"{"__proto__":42,"message":"\"; throw Error('oops') //","symbol":"🌱"}"#;
    assert_eq!(execute(Trust::Reviewed, IDENTITY, data).unwrap(), data);
    let exact = format!("\"{}\"", "x".repeat(JSON_LIMIT - 2));
    assert_eq!(execute(Trust::Reviewed, IDENTITY, &exact).unwrap(), exact);
    for body in [
        "throw new Error('synthetic-private-value')",
        "return new Promise(() => {})",
    ] {
        let err = run(&format!(
            "export default async function run(ctx) {{ {body} }}"
        ))
        .unwrap_err();
        assert_eq!(err, Error::Execution);
        assert!(!format!("{err} {err:?}").contains("synthetic-private-value"));
    }
    for body in [
        "return undefined",
        "return 1n",
        "const x = {}; x.x = x; return x",
        "return '🌱'.repeat(16384)",
    ] {
        let src = format!("export default async function run(ctx) {{ {body} }}");
        assert_eq!(run(&src), Err(Error::InvalidResult));
    }
    assert_eq!(
        run("export default async function set(ctx) { globalThis.marker=42; return true; }")
            .unwrap(),
        "true"
    );
    assert_eq!(
        run("export default async function get(ctx) { return typeof globalThis.marker; }").unwrap(),
        r#""undefined""#
    );
    assert_eq!(
        std::thread::spawn(|| execute(Trust::Reviewed, DOUBLE, "21"))
            .join()
            .unwrap(),
        Err(Error::WrongOwner)
    );
}
