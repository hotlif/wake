type Labels<T> = { [K in keyof T]?: string };
export const id = <T>(x: T): T => x;
