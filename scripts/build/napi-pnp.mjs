// Loaded only by the NAPI CLI. Its atomic writes must sync the open file
// before renaming it. Yarn 4.19 wraps real descriptors but stubs sync().
import { fsync, promises } from 'node:fs'
import { syncBuiltinESMExports } from 'node:module'
import { promisify } from 'node:util'

if (process.versions.pnp) {
  const syncDescriptor = promisify(fsync)
  const open = promises.open
  promises.open = async (...args) => {
    const handle = await open(...args)
    const sync = handle.sync.bind(handle)
    handle.sync = async () => {
      try {
        await sync()
      } catch (error) {
        if (error.message !== 'Method not implemented.') throw error
        await syncDescriptor(handle.fd)
      }
    }
    return handle
  }
  syncBuiltinESMExports()
}
