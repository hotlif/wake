import { FederationError, FEDERATION_ERROR_CODES as code, __satisfiesRange } from './federation.js'

function requirePolicy(ok, error, message, details) {
  if (!ok) throw new FederationError(error, message, { phase: 'component-share', retryable: false, details })
}

const id = (scope, key) => JSON.stringify([scope, key])

// The proof is a capability owned by the host module graph. A remote string,
// version or matching manifest cannot prove that two host imports share a cache.
export function hostTable(providers) {
  const hosts = new Map()
  for (const provider of providers) {
    const { scope, key } = provider
    const slot = id(scope, key)
    requirePolicy(!hosts.has(slot) && typeof provider.load === 'function', code.CONFIG_INVALID,
      'Duplicate or invalid host provider', { scope, key })
    hosts.set(slot, { ...provider, package: { ...provider.package },
      requires: Array.from(provider.requires ?? []), css: Array.from(provider.css ?? []),
      styles: Array.from(provider.styles ?? [], sheet => ({ sheet })) })
  }
  return hosts
}

function conflict(ok, scope, group, members, reason, info = {}) {
  requirePolicy(ok, code.COHERENCE_CONFLICT, 'Component group ' + group + ': ' + reason,
    { scope, group, members, reason, ...info })
}

function hostStyles(hosts, provider, seen = new Set()) {
  if (seen.has(provider)) return []
  seen.add(provider)
  const styles = provider.requires.flatMap(key => hostStyles(hosts, hosts.get(id(provider.scope, key)), seen))
  if (provider.css.length) {
    const sheets = provider.css.map(text => {
      const sheet = new CSSStyleSheet()
      sheet.replaceSync(text)
      return { sheet }
    })
    provider.styles.push(...sheets)
    provider.css = []
  }
  return [...styles, ...provider.styles]
}

function checkHostClosure(hosts, provider, seen) {
  if (seen.has(provider)) return
  seen.add(provider)
  for (const key of provider.requires) {
    const next = hosts.get(id(provider.scope, key))
    conflict(next && provider.source && next.source === provider.source, provider.scope,
      provider.group ?? provider.key, [provider.key, key], 'incomplete host dependency chain')
    checkHostClosure(hosts, next, seen)
  }
}

function compatible(pkg, requirement) {
  return ['name', 'packageContext', 'buildVariant'].every(k => pkg[k] === requirement.package[k]) &&
    __satisfiesRange(pkg.version, requirement.requiredVersion)
}

// Validate the complete plan without importing any modules. Lazy providers
// stay cold. Each unit owns one pending choice, even for concurrent mounts.
export function planShares(shared, scope, hosts, selected, owner, loadFallback, hostBinding) {
  const units = new Map(), byKey = new Map(), checked = new Set()
  for (const [key, requirement] of Object.entries<any>(shared)) {
    if (requirement.scope !== scope) continue
    const { group, member } = requirement
    const slot = JSON.stringify([scope, group ? 'group' : 'key', group ?? key])
    const host = hosts.get(id(scope, key))
    if (!units.has(slot)) units.set(slot, { slot, group, keys: [], hosts: [], fallback: requirement.fallback })
    const unit = units.get(slot)
    unit.keys.push(key)
    if (host) unit.hosts.push(host)
    byKey.set(key, unit)
    if (group) {
      conflict(typeof group === 'string' && typeof member === 'string' &&
        JSON.stringify(requirement.fallback) === JSON.stringify(unit.fallback),
        scope, group, unit.keys, 'members need one fallback graph')
    }
  }
  for (const unit of units.values()) {
    const { group, keys, hosts: local, fallback } = unit
    if (group) {
      conflict(new Set(keys.map(k => shared[k].member)).size === keys.length, scope, group, keys, 'duplicate group member')
      if (local.length) {
        const proof = local[0].source
        conflict(local.length === keys.length && proof && typeof proof === 'object' &&
          local.every(p => p.source === proof && p.group === group), scope, group, keys,
          'missing or unrelated host members', { provided: local.map(p => p.key) })
      }
    }
    for (const key of keys) {
      const requirement = shared[key]
      const host = hosts.get(id(scope, key))
      const pkg = host?.package ?? requirement.package
      const details = { scope, key, requiredVersion: requirement.requiredVersion, actual: pkg.version, owner: host ? 'host' : owner }
      const valid = (host || fallback) && compatible(pkg, requirement)
      if (group) conflict(valid, scope, group, keys, 'incompatible or missing member', details)
      requirePolicy(valid, code.SHARE_UNSATISFIABLE, 'Incompatible or missing component provider', details)
      if (host) {
        checkHostClosure(hosts, host, checked)
        // A manual Button provider must not bypass the local renderer proof
        // simply by omitting the dependency list produced by the host build.
        for (const dep of requirement.requires ?? fallback?.[0].shared ?? []) {
          const target = shared[dep]
          if (!target.group && target.package.name !== '@crab-dev/rc-config-provider') continue
          const actual = hosts.get(id(scope, dep))
          conflict(actual && host.source && typeof host.source === 'object' && actual.source === host.source,
            scope, target.group ?? dep, [key, dep], 'consumer and runtime must share one host graph')
        }
      }
    }
  }
  async function resolveShare(key, path = []) {
    const unit = byKey.get(key)
    requirePolicy(unit, code.SHARE_UNSATISFIABLE, 'Missing component provider', { scope, key })
    const { slot, group, keys, hosts: local, fallback } = unit
    requirePolicy(!path.includes(slot), code.SHARE_UNSATISFIABLE, 'Circular fallback dependency', { scope, key, path })
    const identity = local.length ? 'host' : owner
    const nested = local.length ? [] : await Promise.all(fallback[0].shared.map(k => resolveShare(k, [...path, slot])))
    if (!selected.has(slot)) {
      const task = Promise.resolve().then(async () => {
        const bindings = new Map()
        if (local.length) {
          await Promise.all(local.map(async provider => {
            try {
              const value = await provider.load()
              if (value == null) throw Error('Missing host namespace')
              bindings.set(provider.key, {
                key: provider.key, value: hostBinding(value, provider.namespace === true), styles: hostStyles(hosts, provider),
              })
            } catch (cause) {
              throw new FederationError(code.SHARE_UNSATISFIABLE, 'Host component provider failed', {
                phase: 'component-share', retryable: false, details: { key: provider.key, scope, group }, cause,
              })
            }
          }))
        } else {
          const exports = await loadFallback(fallback, nested)
          const styles = [...nested.flatMap(x => x.styles), ...fallback[0].css]
          for (const memberKey of keys) {
            const value = group ? exports[shared[memberKey].member] : exports
            if (group) conflict(value != null, scope, group, keys, 'missing fallback namespace')
            bindings.set(memberKey, { key: memberKey, value, styles })
          }
        }
        return bindings
      })
      selected.set(slot, { identity, task })
      void task.catch(() => { if (selected.get(slot)?.task === task) selected.delete(slot) })
    }
    const choice = selected.get(slot)
    requirePolicy(identity === choice.identity, code.SHARE_SINGLETON_CONFLICT,
      'Conflicting provider owner', { scope, key, group })
    const binding = (await choice.task).get(key)
    if (group) conflict(binding, scope, group, keys, 'inconsistent group membership')
    return binding
  }
  return resolveShare
}
