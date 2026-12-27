/** Augmented by wake-dependency-types in the consuming workspace. */
export interface DependencyModules {}

type PackageName<T extends string> =
  T extends `@${infer Scope}/${infer Name}` ? Scope extends '' | `${string}@${string}` | `${string}/${string}` ? never : Bare<Name> :
  Bare<T>
type Bare<T extends string> = T extends '' | `.${string}` | `${string}/${string}` | `${string}@${string}` ? never : T
type Version = `${number}.${number}.${number}` | `${number}.${number}.${number}-${string}` | `${number}.${number}.${number}+${string}`
type Valid<T extends string> = string extends T ? never :
  T extends `@${infer Scope}/${infer Name}@${Version}` ? PackageName<`@${Scope}/${Name}`> :
  T extends `${infer Name}@${Version}` ? PackageName<Name> : PackageName<T>

/** Lazily import an installed package. An explicit version must match exactly. */
export function get<K extends keyof DependencyModules>(key: K): Promise<DependencyModules[K]>
export function get<const T extends string>(key: keyof DependencyModules extends never
  ? T & ([Valid<T>] extends [never] ? never : unknown) : never): Promise<Record<string, unknown>>
