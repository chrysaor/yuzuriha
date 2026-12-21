interface Context { input: number }
export default async function execute(ctx: Context): Promise<number> {
    return await Promise.resolve(ctx.input * 2);
}
