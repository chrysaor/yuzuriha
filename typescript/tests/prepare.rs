use yuzuriha_typescript::{Error, Limits, prepare};

#[test]
fn prepares_the_typed_actor() {
    let js = prepare(include_str!("../examples/lookup.ts"), Limits::default()).unwrap();
    assert!(js.contains("export default async function"));
    assert!(js.contains("await ctx.tools.lookup"));
    assert!(!js.contains("interface Context"));
    assert!(!js.contains("Promise<"));
}

const ENTRY: &str = "export default async function execute(ctx: unknown) { return ctx; }";

#[test]
fn only_a_single_async_function_and_local_types_are_allowed() {
    for source in [
        "",
        "interface C {}",
        "export default function run(ctx) {}",
        "export default async function* run(ctx) {}",
        "export default async function run() {}",
        "export default async function run(ctx, other) {}",
        "export default async function run(ctx = {}) {}",
        "export default async function run(...ctx) {}",
        "export default async function run(ctx?: string) {}",
        "export default async function run({input}) {}",
        "export default async (ctx) => ctx",
        "export default class C {}",
    ] {
        assert!(prepare(source, Limits::default()).is_err(), "{source}");
    }
    for prefix in [
        "globalThis.sideEffect();",
        "export const value = 1;",
        "export * from 'x';",
        "'use strict';",
        "export type T = string;",
        ENTRY,
    ] {
        assert!(prepare(&format!("{prefix}\n{ENTRY}"), Limits::default()).is_err());
    }
}

#[test]
fn detects_nested_and_erased_imports_before_transformation() {
    for source in [
        format!("import type {{ T }} from 'x'; {ENTRY}"),
        format!("import 'x'; {ENTRY}"),
        format!("type T = import('x').Type; {ENTRY}"),
        format!("import X = require('x'); {ENTRY}"),
        "export default async function run(ctx) { return () => import(ctx.path); }".into(),
        "export default async function run(ctx) { return import.meta.url; }".into(),
        "export default async function run(ctx) { return require('x'); }".into(),
    ] {
        assert_eq!(
            prepare(&source, Limits::default()),
            Err(Error::ModuleReference)
        );
    }
    let js = prepare(
        "export default async function run(ctx) { return 'import(x)'; }",
        Limits::default(),
    )
    .unwrap();
    assert!(js.contains("import(x)"));
}

#[test]
fn malformed_input_and_early_errors_are_redacted() {
    for source in [
        "export default async function run(ctx) { const private_value = ; }",
        "export default async function run(ctx) { let private_value; let private_value; }",
    ] {
        let error = prepare(source, Limits::default()).unwrap_err();
        assert_eq!(error, Error::InvalidSource);
        assert!(!format!("{error:?} {error}").contains("private_value"));
    }
}

#[test]
fn limits_are_inclusive_utf8_bytes() {
    let source = format!("type 名 = string; // 유즈리하\n{ENTRY}");
    let js = prepare(&source, Limits::default()).unwrap();
    let exact = Limits {
        source_bytes: source.len(),
        output_bytes: js.len(),
    };
    assert_eq!(prepare(&source, exact).unwrap(), js);
    assert_eq!(
        prepare(
            &source,
            Limits {
                source_bytes: source.len() - 1,
                ..exact
            }
        ),
        Err(Error::SourceTooLarge)
    );
    assert_eq!(
        prepare(
            &source,
            Limits {
                output_bytes: js.len() - 1,
                ..exact
            }
        ),
        Err(Error::OutputTooLarge)
    );
}
