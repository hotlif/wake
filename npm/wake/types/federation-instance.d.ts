/** Available only in a private URL component graph. */
declare module 'wake:federation/instance' {
  export const signal: AbortSignal
  export function onDispose(cleanup: () => void | Promise<void>): void
}
