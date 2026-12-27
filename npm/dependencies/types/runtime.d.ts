export type Resource = Readonly<{
  url: string
  integrity: string
  size: number
} & ({ kind: 'javascript'; mime: 'text/javascript' | 'application/javascript' } |
     { kind: 'css'; mime: 'text/css' })>

declare const verifiedCenter: unique symbol
export function isDependencyCenter(value: unknown): value is DependencyCenter
export interface DependencyCenter {
  readonly [verifiedCenter]: true
  /** Returns a private transferable copy. Approve the URL and digest before lookup. */
  load(asset: Resource, signal?: AbortSignal): Promise<Uint8Array<ArrayBuffer>>
  /** Immutable verified content. Object URLs belong to the consuming realm. */
  loadBlob(asset: Resource, signal?: AbortSignal): Promise<Blob>
  preload(asset: Resource, signal?: AbortSignal): Promise<void>
  dispose(): void
}
export function createDependencyCenter(options?: {
  fetch?: typeof fetch
  /** Prefer browser HTTP cache for approved assets. Always verify returned bytes. */
  persistent?: boolean
  maxBytes?: number
  maxEntries?: number
}): DependencyCenter
export interface RequestCache<T> {
  read(key: string, start: (signal: AbortSignal) => Promise<T>, signal?: AbortSignal, source?: string): Promise<T>
  dispose(): void
}
export function createRequestCache<T>(options: {
  maxEntries: number
  maxBytes?: number
  size?: (value: T) => number
  expired?: (value: T) => boolean
  timeoutMs?: number
}): RequestCache<T>
export class ResourceError extends Error {
  readonly code: string
  constructor(code: string, message: string)
}
export const maxAssetSize: number
export function resourceIdentity(asset: Resource): string
export function sha384Digest(value: unknown): value is string
export function verifyIntegrity(bytes: Uint8Array<ArrayBuffer>, integrity: string): Promise<void>
export function readBounded(response: Response, maximum: number, expected?: number): Promise<Uint8Array<ArrayBuffer>>
export function throwIfAborted(signal?: AbortSignal): void
export function waitWithSignal<T>(promise: Promise<T>, signal?: AbortSignal): Promise<T>
export function satisfiesRange(version: string, range: string): boolean
