import type { Key } from './index.js'

export interface TransitionOptions {
  /** Positive safe integer, default 1024. Bounds logical edits per batch. */
  batchSize?: number
  /** Positive finite frame target in milliseconds. May reduce subsequent batches. */
  frameBudgetMs?: number
}

export interface ProgressiveListOptions<T> extends TransitionOptions {
  /** Use the same pure, stable, unique key as keyed(). */
  key: (item: T) => Key
}

export interface ProgressiveList<T> {
  /** Latest published immutable snapshot, including intermediate batches. */
  items(): readonly T[]
  /** False once the final snapshot is published, even while effects are running. */
  pending(): boolean
  /** Supersede any transition and use the ordinary microtask commit. */
  readonly set: (items: readonly T[]) => void
  /** Options are read at request time. Invalid keys throw before scheduling.
   * Settles after the outer commit, rejecting
   * for unhandled commit errors in this list's mount root only. */
  readonly transition: (items: readonly T[], options?: TransitionOptions) => Promise<'completed' | 'cancelled'>
  /** Keep the current snapshot and drop the remaining work. */
  cancel(): void
  /** Publish synchronously. Nested calls leave remaining phases to the outer commit. */
  finish(): void
}

export function useProgressiveList<T>(
  initial: readonly T[], options: ProgressiveListOptions<T>,
): ProgressiveList<T>
