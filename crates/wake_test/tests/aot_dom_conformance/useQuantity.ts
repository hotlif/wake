import { useState } from '@crab-dev/aot-dom'

export function useQuantity(initial: number) {
  const [value, setValue] = useState(initial)
  return [value, setValue] as const
}

export function useQuote() {
  const [price, update] = useState(3)
  const quote = { price }
  return { quote, update }
}

export const useScaled = (n: number, factor = 2) => {
  const product = n * factor
  return { product }
}

export const useSummary = (format: (n: number) => string, ...values: number[]) => {
  const total = values.reduce((a, b) => a + b, 0)
  return { total, show: () => format(total) }
}
