'use strict'

export {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  clock,
  describe,
  expect,
  it,
  mock,
  network,
  test,
} from './test.js'

function contextError() {
  const error: Error & { code?: string } = new Error('@crab-dev/wake/test/dom can only be used inside wake test')
  error.name = 'WakeError'
  error.code = 'WAKE_TEST_CONTEXT'
  return error
}

function unavailable(..._args: unknown[]): never {
  throw contextError()
}

const screenEntries = { debug: unavailable }
for (const family of [
  'Role',
  'Text',
  'LabelText',
  'DisplayValue',
  'PlaceholderText',
  'AltText',
  'Title',
  'TestId',
]) {
  for (const prefix of ['getBy', 'getAllBy', 'queryBy', 'queryAllBy', 'findBy', 'findAllBy']) {
    screenEntries[`${prefix}${family}`] = unavailable
  }
}
const screen = Object.freeze(screenEntries)

const userEvent = Object.freeze({ setup: unavailable })

const fireEvent = Object.freeze(Object.assign(
  (...args) => unavailable(...args),
  {
    change: unavailable,
    click: unavailable,
    input: unavailable,
    keyDown: unavailable,
    keyUp: unavailable,
    submit: unavailable,
  },
))

export {
  unavailable as cleanup,
  fireEvent,
  unavailable as prettyDOM,
  unavailable as render,
  unavailable as renderComponent,
  unavailable as renderHook,
  screen,
  userEvent,
  unavailable as waitFor,
  unavailable as waitForElementToBeRemoved,
  unavailable as within,
}

Object.freeze(exports)
