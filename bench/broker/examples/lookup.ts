export default async function execute(ctx: LookupContext): Promise<number | "denied" | "overloaded" | "deadline" | "failed"> {
    if (Object.keys(ctx.input).join() !== "id") throw Error("unexpected context");
    try {
        return await ctx.tools.lookup(ctx.input.id);
    } catch (error) {
        if (error instanceof Error) {
            switch (error.message) {
                case "lookup denied": return "denied";
                case "lookup overloaded": return "overloaded";
                case "lookup deadline": return "deadline";
            }
        }
        return "failed";
    }
}
