/** Frame-local signal. Do not rely on notification after document destruction. */
export declare const signal: AbortSignal

/** Best-effort synchronous pagehide cleanup. Host teardown never awaits guest code. */
export declare function onDispose(cleanup: () => void): void
