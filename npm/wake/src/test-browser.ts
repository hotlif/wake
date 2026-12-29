'use strict'

// The test host supplies the live module inside a Chromium page.
function unavailable(..._args: unknown[]): never {
  throw Object.assign(
    new Error('@crab-dev/wake/test/browser can only be used inside a Wake browser test'),
    { name: 'WakeError', code: 'WAKE_TEST_CONTEXT' },
  )
}

export {
  unavailable as cleanup,
  unavailable as render,
  unavailable as waitFor,
}

Object.freeze(exports)
