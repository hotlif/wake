'use strict'

interface Handle { watchControl(message: string): void }
const contexts = new WeakMap<object, { handle: Handle; fatalError?: Error }>()

function registerTestContext(context: object, handle: Handle) {
  contexts.set(context, { handle, fatalError: undefined })
}

function sendTestWatchControl(context: object, control: unknown) {
  const record = contexts.get(context)
  if (!record) throw new TypeError('Expected a Wake TestContext')
  record.handle.watchControl(JSON.stringify(control))
}

function setTestContextFatalError(context: object, error: Error) {
  const record = contexts.get(context)
  if (!record) throw new TypeError('Expected a Wake TestContext')
  record.fatalError = error
}

function getTestContextFatalError(context: object) {
  return contexts.get(context)?.fatalError
}

export {
  getTestContextFatalError,
  registerTestContext,
  sendTestWatchControl,
  setTestContextFatalError,
}
