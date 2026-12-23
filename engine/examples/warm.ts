interface Context { input: number }
export default async function execute(ctx: Context): Promise<number> {
    if ("previousTurn" in globalThis) throw Error("retained global");
    Object.defineProperty(globalThis, "previousTurn", { value: ctx.input });
    await Promise.resolve();
    if (Reflect.get(globalThis, "previousTurn") !== ctx.input) throw Error("lost marker");
    return ctx.input * 2;
}
