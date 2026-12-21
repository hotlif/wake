// Reviewed ceilings in bytes, in the order JS raw, JS gzip, initial raw,
// initial gzip. Never derive limits from the build under test.
const budgets = {
  native:    { explicit: [640, 400, 740, 500], html: [1040, 540, 1160, 660] },
  static:    { explicit: [1500, 820, 1620, 920], html: [1560, 840, 1680, 960] },
  decorated: { explicit: [1820, 980, 1940, 1080], html: [1880, 1000, 2000, 1120] },
  labeled:   { explicit: [2660, 1320, 2780, 1440], html: [2720, 1340, 2840, 1460] },
  counter:   { explicit: [2620, 1300, 2740, 1400], html: [2660, 1320, 2800, 1440] },
  cell:      { explicit: [20560, 7320, 20680, 7420], html: [20620, 7340, 20740, 7460] },
  computed:  { explicit: [3300, 1600, 3420, 1700], html: [3340, 1620, 3480, 1740] },
  data:      { explicit: [3320, 1600, 3440, 1720], html: [3360, 1620, 3500, 1740] },
  disabled:  { explicit: [3320, 1600, 3440, 1720], html: [3360, 1620, 3500, 1740] },
  input:     { explicit: [23360, 8320, 23460, 8440], html: [23400, 8360, 23520, 8480] },
  sites:     { explicit: [3460, 1320, 3580, 1440], html: [3520, 1340, 3640, 1460] },
  repeated:  { explicit: [27600, 10040, 27720, 10140], html: [27640, 10060, 27780, 10180] },
  packed:    { explicit: [44260, 15920, 44360, 16020], html: [44300, 15940, 44420, 16060] },
  todo:      { explicit: [46560, 17040, 49140, 18220], html: [46620, 17060, 49220, 18240] },
}

function checkSize(label, value, limit) {
  if (!Number.isSafeInteger(value) || value <= 0 || !Number.isSafeInteger(limit) || value > limit) {
    throw new Error(`${label} measured ${value}, limit ${limit}`)
  }
}

export function checkProduction(casesMeasured, limits = budgets) {
  const missing = new Set(Object.keys(limits).flatMap(name => ['explicit ' + name, 'html ' + name]))
  for (const { mode, name, markers, js, initial } of casesMeasured) {
    const label = mode + ' ' + name
    if (!Object.hasOwn(limits, name) || !['explicit', 'html'].includes(mode) || !limits[name][mode]) {
      throw new Error('Unexpected production case ' + label)
    }
    if (!missing.delete(label)) throw new Error('Duplicate production case ' + label)
    const [raw, gzip, total, compressed] = limits[name][mode]
    checkSize(label + ' js.files', js.files, 1)
    checkSize(label + ' js.raw', js.raw, raw)
    checkSize(label + ' js.gzip', js.gzip, gzip)
    checkSize(label + ' initial.files', initial.files, name === 'todo' ? 3 : 2)
    checkSize(label + ' initial.raw', initial.raw, total)
    checkSize(label + ' initial.gzip', initial.gzip, compressed)
    if (markers.includes('progressive') || markers.includes('measurements') || (name === 'cell' && markers.includes('keyed')) ||
        (name === 'input' && markers.some(key => ['keyed', 'rowProxy', 'properties', 'selection'].includes(key)))) {
      throw new Error(`Unexpected helpers in ${label}: ${markers.join(', ')}`)
    }
    if (markers.includes('memo') !== (name === 'todo')) {
      throw new Error(`Unexpected memo dependencies in ${mode} ${name}: ${markers.join(', ')}`)
    }
    if (['counter', 'sites', 'labeled', 'computed', 'data', 'disabled'].includes(name)) {
      const heavy = ['cells', 'hooks', 'keyed', 'rowProxy', 'properties', 'composition']
      if (!markers.includes('microtask') || markers.some(key => heavy.includes(key))) {
        throw new Error(`Unexpected direct text dependencies in ${label}: ${markers.join(', ')}`)
      }
    }
    if (['native', 'static', 'decorated'].includes(name) && markers.length) {
      throw new Error(`Unnecessary helpers in ${mode} ${name} build: ${markers.join(', ')}`)
    }
    if (['cell', 'packed', 'repeated'].includes(name) && markers.includes('rowProxy')) {
      throw new Error(`Row proxy retained in ${mode} ${name}`)
    }
    if (['cell', 'packed', 'repeated'].includes(name) && (markers.includes('properties') || markers.includes('composition'))) {
      throw new Error(`Form property writer retained in ${mode} ${name}`)
    }
    if ((name === 'todo' && !markers.includes('properties')) ||
        (['todo', 'input'].includes(name) && !markers.includes('composition'))) {
      throw new Error(`Missing form property writer in ${mode} ${name}`)
    }
    if (['snapshotIndex', 'snapshotMoves'].some(marker => markers.includes(marker) !== (name === 'packed'))) {
      throw new Error('Unexpected keyed snapshot index in ' + mode + ' ' + name)
    }
    if (markers.includes('hostTemplate') !== (name === 'packed')) {
      throw new Error(`Unexpected template dependencies in ${mode} ${name}: ${markers.join(', ')}`)
    }
  }
  if (missing.size) throw new Error('Missing production cases ' + [...missing].join(', '))
}
