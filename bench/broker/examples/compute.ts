interface Context { input: number[] }

export default async function compute(ctx: Context): Promise<number[]> {
    return ctx.input.map(value => {
        for (let i = 0; i < 64; i++) {
            value = (value * 31 + i) % 1000003;
        }
        return value;
    });
}
