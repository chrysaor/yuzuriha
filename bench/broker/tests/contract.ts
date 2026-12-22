// Compile only. These invalid calls must stay invalid.
declare const ctx: LookupContext;
const value: Promise<number> = ctx.tools.lookup(ctx.input.id);
// @ts-expect-error The host only grants lookup.
ctx.tools.delete(ctx.input.id);
// @ts-expect-error Numeric IDs are outside the contract.
ctx.tools.lookup(123);
// @ts-expect-error The result must be awaited.
const immediate: number = ctx.tools.lookup("shared");
// @ts-expect-error The host never exposes a credential.
ctx.input.token;
