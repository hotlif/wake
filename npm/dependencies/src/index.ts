// Wake replaces direct calls with issuer-relative dynamic imports. A native
// import here would resolve from this package and could select another version.
export async function get(_coordinate: string): Promise<unknown> {
  throw new Error('Use a named import of get from @crab-dev/dependencies in a Wake application build')
}
