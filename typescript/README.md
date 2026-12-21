# Prepare a trusted TypeScript actor

This unpublished Rust package turns a UTF-8 TypeScript module into owned
JavaScript ESM for a future host. It has a separate dependency graph and
lockfile. Use the repository toolchain. The compiler package requires Rust
1.98 or later. The Tokio admission library still targets Rust 1.85.

```rust
use yuzuriha_typescript::{prepare, Limits};

let module = prepare(r#"
    interface Context { input: number }
    export default async function execute(ctx: Context): Promise<number> {
        return ctx.input + 1;
    }
"#, Limits::default())?;
assert!(module.contains("return ctx.input + 1"));
# Ok::<(), yuzuriha_typescript::Error>(())
```

Supply one default async function declaration with a single required
identifier parameter. Its name is arbitrary. Local interfaces and type aliases
are allowed. Top-level side effects, extra exports, static or dynamic imports,
import types, import metadata and a direct reference to `require` are rejected.
The parser checks syntax and early semantic errors. It does not resolve types
or check that a tool exists. The emitted module is parsed again as JavaScript.

The default limits are 64 KiB of source and 128 KiB of generated code. The
output limit is checked after generation. Neither limit bounds CPU time, stack
depth or peak compiler memory. Returned errors omit source text. Generated code
can contain private data. Do not log it.

## Run the reviewed fixture

From the repository root, run `make typescript-check` with Node.js 24.
The [fixture](examples/lookup.ts) awaits a synthetic lookup. A test invokes
Node on that fixture alone, checks the result and confirms a rejected tool
call propagates. To inspect the generated ESM without execution, run
`cargo run --manifest-path typescript/Cargo.toml --locked --example prepare`.

## Trust boundary

Use only reviewed source in a trusted build environment. Module validation
does not constrain global access, dynamically constructed code, execution
time or side effects inside a function. The compiler provides no execution
API or sandbox. Do not expose it to arbitrary uploads. See the proposed
[host requirements](../docs/security.md). The ISC notice for the locked Oxc
transformer dependency is retained in [notices](notices/).
