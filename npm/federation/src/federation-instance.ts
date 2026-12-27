// Factory builds bind this subpath to the current mount before resolving files.
// Never allocate a page-wide fallback that could share resources across mounts.
function unavailable(): never {
  throw new Error('@crab-dev/federation/instance requires a Wake Federation component factory')
}

export const signal = unavailable()
export { unavailable as onDispose }
