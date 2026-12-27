function parseVersion(value) {
  const input = String(value ?? '').trim()
  const match = /^(?:v)?(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$/u.exec(input)
  if (match === null) return null
  return {
    major: Number(match[1]),
    minor: Number(match[2]),
    patch: Number(match[3]),
    prerelease: match[4] === undefined ? [] : match[4].split('.'),
    raw: input,
  }
}

function compareIdentifiers(left, right) {
  const leftNumeric = /^\d+$/u.test(left)
  const rightNumeric = /^\d+$/u.test(right)
  if (leftNumeric && rightNumeric) return Number(left) - Number(right)
  if (leftNumeric) return -1
  if (rightNumeric) return 1
  return left < right ? -1 : left > right ? 1 : 0
}

function compareParsedVersions(left, right) {
  for (const field of ['major', 'minor', 'patch']) {
    if (left[field] !== right[field]) return left[field] - right[field]
  }
  if (left.prerelease.length === 0 && right.prerelease.length === 0) return 0
  if (left.prerelease.length === 0) return 1
  if (right.prerelease.length === 0) return -1
  const count = Math.max(left.prerelease.length, right.prerelease.length)
  for (let index = 0; index < count; index += 1) {
    if (left.prerelease[index] === undefined) return -1
    if (right.prerelease[index] === undefined) return 1
    const compared = compareIdentifiers(left.prerelease[index], right.prerelease[index])
    if (compared !== 0) return compared
  }
  return 0
}

function partialVersion(value) {
  const input = String(value).trim().replace(/^v/u, '')
  const match = /^(\d+|[xX*])(?:\.(\d+|[xX*]))?(?:\.(\d+|[xX*]))?(?:-([0-9A-Za-z.-]+))?$/u.exec(input)
  if (match === null) return null
  const parts = match.slice(1, 4)
  const wildcardIndex = parts.findIndex((part) => part === undefined || /^[xX*]$/u.test(part))
  if (wildcardIndex >= 0 && parts.slice(wildcardIndex + 1).some((part) => part !== undefined && !/^[xX*]$/u.test(part))) {
    return null
  }
  const precision = wildcardIndex === -1 ? 3 : wildcardIndex
  if (precision < 3 && match[4] !== undefined) return null
  return {
    major: precision >= 1 ? Number(parts[0]) : 0,
    minor: precision >= 2 ? Number(parts[1]) : 0,
    patch: precision >= 3 ? Number(parts[2]) : 0,
    prerelease: match[4] === undefined ? [] : match[4].split('.'),
    precision,
  }
}

function upperForPartial(version) {
  if (version.precision <= 1) return { major: version.major + 1, minor: 0, patch: 0, prerelease: [] }
  return { major: version.major, minor: version.minor + 1, patch: 0, prerelease: [] }
}

function comparator(operator, version) {
  return { operator, version }
}

function expandRangeToken(token) {
  if (token === '' || token === '*' || /^x$/iu.test(token)) return []
  const operatorMatch = /^(\^|~|>=|<=|>|<|=)?(.+)$/u.exec(token)
  if (operatorMatch === null) return null
  const operator = operatorMatch[1] ?? ''
  const version = partialVersion(operatorMatch[2])
  if (version === null) return null
  const lower = { ...version }

  if (operator === '^') {
    let upper
    if (version.major > 0 || version.precision === 1) {
      upper = { major: version.major + 1, minor: 0, patch: 0, prerelease: [] }
    } else if (version.minor > 0 || version.precision === 2) {
      upper = { major: 0, minor: version.minor + 1, patch: 0, prerelease: [] }
    } else {
      upper = { major: 0, minor: 0, patch: version.patch + 1, prerelease: [] }
    }
    return [comparator('>=', lower), comparator('<', upper)]
  }
  if (operator === '~') {
    return [comparator('>=', lower), comparator('<', upperForPartial(version))]
  }
  if (operator !== '' && version.precision < 3) {
    if (operator === '>') return [comparator('>=', upperForPartial(version))]
    if (operator === '<=') return [comparator('<', upperForPartial(version))]
    return [comparator(operator, lower)]
  }
  if (operator === '' && version.precision < 3) {
    return [comparator('>=', lower), comparator('<', upperForPartial(version))]
  }
  return [comparator(operator === '' ? '=' : operator, lower)]
}

function parseComparatorSet(value) {
  const input = value.trim()
  if (input === '' || input === '*') return []
  const hyphen = /^(\S+)\s+-\s+(\S+)$/u.exec(input)
  if (hyphen !== null) {
    const lower = partialVersion(hyphen[1])
    const upper = partialVersion(hyphen[2])
    if (lower === null || upper === null) return null
    const upperComparator = upper.precision < 3
      ? comparator('<', upperForPartial(upper))
      : comparator('<=', upper)
    return [comparator('>=', lower), upperComparator]
  }
  const comparators = []
  for (const token of input.split(/\s+/u)) {
    const expanded = expandRangeToken(token)
    if (expanded === null) return null
    comparators.push(...expanded)
  }
  return comparators
}

function testComparator(version, entry) {
  const compared = compareParsedVersions(version, entry.version)
  if (entry.operator === '=') return compared === 0
  if (entry.operator === '>') return compared > 0
  if (entry.operator === '>=') return compared >= 0
  if (entry.operator === '<') return compared < 0
  if (entry.operator === '<=') return compared <= 0
  return false
}

export function satisfiesRange(versionValue, rangeValue) {
  const version = parseVersion(versionValue)
  if (version === null) return false
  const range = String(rangeValue ?? '*').trim()
  for (const alternative of range.split('||')) {
    if (alternative.trim() === '') continue
    const comparators = parseComparatorSet(alternative)
    if (comparators === null) continue
    if (version.prerelease.length > 0) {
      const permitsPrerelease = comparators.some((entry) =>
        entry.version.prerelease.length > 0 &&
        entry.version.major === version.major &&
        entry.version.minor === version.minor &&
        entry.version.patch === version.patch)
      if (!permitsPrerelease) continue
    }
    if (comparators.every((entry) => testComparator(version, entry))) return true
  }
  return false
}
