// Identical per-instance state and business work for both transports.
export function model() {
  let count = 0
  return ({ action, seed }) => {
    if (action === 'click') count++
    if (action === 'rows') return { rows: Array.from({ length: 100 }, (_, i) => seed + i) }
    if (action === 'compute') {
      let x = seed
      for (let i = 0; i < 6000000; i++) x = Math.imul(x ^ (x >>> 13), 1664525) + i | 0
      return { result: x }
    }
    return { count }
  }
}
