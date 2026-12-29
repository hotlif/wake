// Reviewed ceilings in bytes, in the order JS raw, JS gzip, initial raw,
// initial gzip. Never derive limits from the build under test.
// The six direct-text cases include the Chrome 69 Promise fallback (+128
// raw, +32 gzip). Packed and todo keep their raw cap and reserve 256 gzip
// bytes for the shared scheduler, own-property fallback and hot state hooks.
// Static-only pages must still omit all scheduling code.
const budgets = {
  native:    { explicit: [640, 400, 740, 500], html: [1040, 540, 1160, 660] },
  static:    { explicit: [1500, 820, 1620, 920], html: [1560, 840, 1680, 960] },
  decorated: { explicit: [1820, 980, 1940, 1080], html: [1880, 1000, 2000, 1120] },
  defaults:  { explicit: [1820, 980, 1940, 1080], html: [1880, 1000, 2000, 1120] },
  layered:   { explicit: [1820, 980, 1940, 1080], html: [1880, 1000, 2000, 1120] },
  layeredCounter: { explicit: [3600, 1720, 3720, 1840], html: [3660, 1740, 3780, 1860] },
  labeled:   { explicit: [2788, 1352, 2908, 1472], html: [2848, 1372, 2968, 1492] },
  counter:   { explicit: [2748, 1332, 2868, 1432], html: [2788, 1352, 2928, 1472] },
  cell:      { explicit: [20560, 7320, 20680, 7420], html: [20620, 7340, 20740, 7460] },
  templateCards: { explicit: [3900, 1900, 4020, 2020], html: [3960, 1920, 4080, 2040] },
  fixedInputs: { explicit: [3600, 1720, 3720, 1840], html: [3660, 1740, 3780, 1860] },
  mixedInputs: { explicit: [3760, 1760, 3880, 1880], html: [3820, 1780, 3940, 1900] },
  switchingInputs: { explicit: [3700, 1740, 3820, 1860], html: [3760, 1760, 3880, 1880] },
  computed:  { explicit: [3428, 1632, 3548, 1732], html: [3468, 1652, 3608, 1772] },
  data:      { explicit: [3448, 1632, 3568, 1752], html: [3488, 1652, 3628, 1772] },
  disabled:  { explicit: [3448, 1632, 3568, 1752], html: [3488, 1652, 3628, 1772] },
  input:     { explicit: [23360, 8320, 23460, 8440], html: [23400, 8360, 23520, 8480] },
  sites:     { explicit: [3588, 1352, 3708, 1472], html: [3648, 1372, 3768, 1492] },
  repeated:  { explicit: [27600, 10040, 27720, 10140], html: [27640, 10060, 27780, 10180] },
  packed:    { explicit: [44260, 16176, 44360, 16276], html: [44300, 16196, 44420, 16316] },
  todo:      { explicit: [46560, 17296, 49140, 18476], html: [46620, 17316, 49220, 18496] },
}

function checkSize(label, value, limit) {
  if (!Number.isSafeInteger(value) || value <= 0 || !Number.isSafeInteger(limit) || value > limit) {
    throw new Error(`${label} measured ${value}, limit ${limit}`)
  }
}

export function checkProduction(casesMeasured, limits = budgets) {
  const missing = new Set(Object.keys(limits).flatMap(name => ['explicit ' + name, 'html ' + name]))
  for (const measured of casesMeasured) {
    const { mode, name, markers } = measured
    const { js, initial } = measured.application ?? measured
    const label = mode + ' ' + name
    if (!Object.hasOwn(limits, name) || !['explicit', 'html'].includes(mode) || !limits[name][mode]) {
      throw new Error('Unexpected production case ' + label)
    }
    if (!missing.delete(label)) throw new Error('Duplicate production case ' + label)
    const [raw, gzip, total, compressed] = limits[name][mode]
    // Registration may add at most 1 KiB raw / 512 B gzip. Combined
    // registration, retry guard and version URLs get 5 KiB / 2 KiB.
    if (measured.application) {
      for (const [group, base, extra, zipped] of [['js', js, 1024, 512], ['initial', initial, 5120, 2048]]) {
        const full = measured[group]
        checkSize(label + ' delivered ' + group + '.files', full.files, base.files)
        checkSize(label + ' delivered ' + group + '.raw', full.raw, base.raw + extra)
        checkSize(label + ' delivered ' + group + '.gzip', full.gzip, base.gzip + zipped)
      }
    }
    checkSize(label + ' js.files', js.files, 1)
    checkSize(label + ' js.raw', js.raw, raw)
    checkSize(label + ' js.gzip', js.gzip, gzip)
    checkSize(label + ' initial.files', initial.files, name === 'todo' ? 3 : 2)
    checkSize(label + ' initial.raw', initial.raw, total)
    checkSize(label + ' initial.gzip', initial.gzip, compressed)
    if (markers.includes('diagnostics') || markers.includes('progressive') || markers.includes('measurements') || (name === 'cell' && markers.includes('keyed')) ||
        (name === 'input' && markers.some(key => ['keyed', 'rowProxy', 'properties', 'selection'].includes(key)))) {
      throw new Error(`Unexpected helpers in ${label}: ${markers.join(', ')}`)
    }
    if (markers.includes('memo') !== (name === 'todo')) {
      throw new Error(`Unexpected memo dependencies in ${mode} ${name}: ${markers.join(', ')}`)
    }
    if (['counter', 'sites', 'labeled', 'computed', 'data', 'disabled', 'layeredCounter', 'templateCards', 'fixedInputs', 'switchingInputs', 'mixedInputs'].includes(name)) {
      const heavy = ['cells', 'hooks', 'keyed', 'rowProxy', 'properties', 'composition']
      if (!markers.includes('microtask') || markers.some(key => heavy.includes(key))) {
        throw new Error(`Unexpected direct text dependencies in ${label}: ${markers.join(', ')}`)
      }
    }
    if (['native', 'static', 'decorated', 'defaults', 'layered'].includes(name) && markers.length) {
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
    if (name === 'templateCards' && (!markers.includes('domTemplate') ||
        markers.includes('jsxObjects') || markers.includes('enumerate'))) {
      throw new Error(`Expected a closed DOM template in ${label}: ${markers.join(', ')}`)
    }
    if (markers.includes('hostTemplate') !== (name === 'packed')) {
      throw new Error(`Unexpected template dependencies in ${mode} ${name}: ${markers.join(', ')}`)
    }
  }
  if (missing.size) throw new Error('Missing production cases ' + [...missing].join(', '))
}
