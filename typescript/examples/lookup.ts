interface Context {
    input: { id: string };
    tools: { lookup(id: string): Promise<number> };
}

export default async function execute(ctx: Context): Promise<number> {
    const value: number = await ctx.tools.lookup(ctx.input.id);
    return value + 1;
}
