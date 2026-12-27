import { installFederationComponents, type ComponentLifecycle } from '@crab-dev/federation'
import { onDispose, signal } from '@crab-dev/federation/instance'

signal.throwIfAborted()
onDispose(() => {})
// @ts-expect-error Cleanup requires a callable.
onDispose(42)

const runtime = installFederationComponents({
  locks: {}, ui: { 'https://cdn.test/Card': ['dialog'] },
  onPhase(event) { event.durationMs.toFixed() },
})
void runtime.preflight([])
void runtime.replaceDevelopment?.({}).then(rollback => rollback())
void runtime.preloadMany(['https://cdn.test/Card'] as const)
const bridge = runtime.createBridge('https://cdn.test/Card', {
  signal: new AbortController().signal, emit: () => true, onRemount() {},
})
void bridge.update({ id: '42' }, { config: { nonce: null } })
// @ts-expect-error Props cannot contain functions.
void bridge.update({ open() {} }, { config: {} })
const lifecycle: ComponentLifecycle<{ id: string }, HTMLElement> = {
  mount({ mountRoot, signal, config, props, ui }) {
    void ui('dialog', 'Confirm?')
    // @ts-expect-error Arbitrary HTML is not a host capability.
    void ui('html', 'arbitrary')
    if (!signal.aborted && config.nonce === null) mountRoot.textContent = props.id
    return mountRoot
  },
  update(instance, { props }) { instance.textContent = props.id },
  unmount(instance) { instance.remove() },
}
void lifecycle
runtime.dispose()

import { createDependencyCenter } from '@crab-dev/dependencies/runtime'
const dependencies = createDependencyCenter({ maxBytes: 1024 })
installFederationComponents({ dependencies }).dispose()
dependencies.dispose()
// @ts-expect-error private cache storage cannot be injected
installFederationComponents({ dependencies: new Map() })
