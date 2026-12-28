function cargoLockString(block, key) {
  const match = block.match(new RegExp(`^${key} = ("(?:[^"\\\\]|\\\\.)*")\\s*$`, 'm'))
  return match ? JSON.parse(match[1]) : null
}

export function parseCargoLock(source) {
  const version = Number(source.match(/^version = (\d+)\s*$/m)?.[1])
  if (!Number.isSafeInteger(version)) throw new Error('Cargo.lock is missing an integer lockfile version')
  const packages = source.split(/^\[\[package\]\]\s*$/m).slice(1).map((block, index) => {
    const name = cargoLockString(block, 'name')
    const packageVersion = cargoLockString(block, 'version')
    if (!name || !packageVersion) throw new Error(`Cargo.lock package ${index + 1} is missing name/version`)
    return {
      name,
      version: packageVersion,
      source: cargoLockString(block, 'source'),
      checksum: cargoLockString(block, 'checksum'),
    }
  })
  return { version, packages }
}
