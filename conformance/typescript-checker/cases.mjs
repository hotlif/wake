// The two substitutions must produce a valid program and at least one tsc error.
export const cases = []
function pair(id, template, valid, invalid, options = {}) {
  for (const [kind, value] of [
    ['valid', valid],
    ['invalid', invalid],
  ]) {
    const entry = options.tsx ? 'main.tsx' : 'main.ts'
    cases.push({
      id: id + '/' + kind,
      entry,
      valid: kind === 'valid',
      files: { [entry]: template.replaceAll('§', () => value), ...options.files },
      flags: options.flags,
    })
  }
}

pair('basic/assignment', 'export const n: number = §', '42', '"42"')
pair('basic/literal', 'export const n: "ok" = §', '"ok"', '"bad"')
pair('basic/bigint', 'export const n: bigint = §', '1n', '1')
pair('basic/symbol', 'export const n: symbol = §', 'Symbol()', '1')
pair('basic/unknown', 'declare const a: unknown; export const n: § = a', 'unknown', 'number')
pair('basic/never', 'declare const a: §; export const n: never = a', 'never', 'number')
pair('basic/void', 'export function f(): void { return § }', 'undefined', '1')
pair('basic/any', 'declare const a: any; export const n: § = a', 'number', 'never')
pair('basic/inference', 'let a = 1; a = §', '2', 'false')
pair('basic/union', 'export const a: string | number = §', '1', 'false')
pair('basic/unicode', '/* 🚀 */\r\nexport const 文: string = §', '"值"', '1')
pair('binding/unresolved', 'const n = 1; export const x = §', 'n', 'missing')
pair('binding/shadow', 'const n = 1; function f(n: string) { const x: § = n }', 'string', 'number')
pair('binding/declaration', '§\nconst n = 1', 'function f(){return n}', 'console.log(n)')
pair('binding/const', '§ n = 1; n = 2', 'let', 'const')
pair('binding/namespace', 'namespace N { export type A = number } const v: N.A = §', '2', '"x"')
pair('binding/merge', 'interface A { a: number } interface A { b: string } const x: A = §', '{a:1,b:""}', '{a:1}')
pair('object/required', 'interface A { a: number } const x: A = §', '{a:1}', '{}')
pair('object/optional', 'interface A { a?: number } const x: A = §', '{}', '{a:false}')
pair('object/excess', 'const x: {a:number} = {a:1§}', '', ',b:1')
pair('object/readonly', 'interface A { § a: number } function f(x:A){ x.a = 2 }', '', 'readonly')
pair('object/index', 'const a: {[k:string]:number} = {key:§}', '2', 'true')
pair('object/intersection', 'type A = {a:number} & {b:string}; const x:A = §', '{a:1,b:""}', '{b:""}')
pair(
  'object/extends',
  'interface A { a:number } interface B extends A { b:boolean } const x:B = §',
  '{a:1,b:true}',
  '{b:true}',
)
pair('object/spread', 'const a = {name:""}; const x:{name:§} = {...a}', 'string', 'number')
pair('object/satisfies', 'const a = {n:§} satisfies {n:number}', '1', 'false')
pair('object/destructure', 'const {n} = {n:1}; const x:§ = n', 'number', 'string')
pair('sequence/array', 'const x: number[] = [1,§]', '2', '"x"')
pair('sequence/tuple', 'const x: [number,string] = [1,§]', '"x"', '2')
pair('sequence/bounds', 'declare const x: [number]; const y = x[§]', '0', '1')
pair('sequence/readonly', 'declare const a: readonly number[]; const x: §number[] = a', 'readonly ', '')
pair('sequence/const', 'const a = ["x",2] as const; const x: § = a[0]', '"x"', '"y"')
pair('function/call', 'function f(n:number){} f(§)', '1', '"a"')
pair('function/arity', 'function f(n:number){} f(§)', '1', '')
pair('function/rest', 'function f(...a:number[]){} f(1,§)', '2', 'false')
pair('function/return', 'function f():number { return § }', '1', 'false')
pair('function/inference', 'function f(){return 1} const n: § = f()', 'number', 'string')
pair('function/context', 'const f: (n:number)=>string = n => §', 'n.toFixed()', 'n')
pair('function/variance', 'declare const f:(n:§)=>void; const g:(n:string|number)=>void=f', 'unknown', 'number')
pair(
  'function/overload',
  'function f(x:string):string; function f(x:number):number; function f(x:any){return x} f(§)',
  '1',
  'false',
)
pair('function/this', 'function f(this:{n:number}){const n:§=this.n}', 'number', 'string')
pair('generic/inference', 'function id<T>(x:T):T{return x} const n:§=id(1)', 'number', 'string')
pair('generic/explicit', 'function id<T>(x:T):T{return x} id<number>(§)', '1', 'false')
pair('generic/constraint', 'function f<T extends {id:number}>(x:T){} f(§)', '{id:1}', '{name:"x"}')
pair('generic/default', 'type Box<T=string> = {item:T}; const a:Box={item:§}', '"x"', '1')
pair('generic/nested', 'interface Box<T>{item:T} const a:Box<Box<number>>={item:{item:§}}', '1', 'false')
pair('generic/key', 'function f<T,K extends keyof T>(a:T,k:K){return a[k]} f({x:2},§)', '"x"', '"z"')
pair('types/keyof', 'type A={a:number}; const k:keyof A=§', '"a"', '"b"')
pair('types/indexed', 'type A={a:number}; const k:A["a"]=§', '1', 'false')
pair('types/typeof', 'let a=1; const k:typeof a=§', '1', 'false')
pair('types/mapped', 'type A={ [K in "x"|"y"]: number }; const a:A=§', '{x:1,y:2}', '{x:1}')
pair('types/conditional', 'type F<T> = T extends string ? number : boolean; const x:F<string>=§', '1', 'false')
pair('types/infer', 'type F<T> = T extends (infer U)[] ? U : never; const x:F<string[]>=§', '"x"', '1')
pair('types/template', 'type A = `id-${number}`; const x:A=§', '"id-1"', '"other"')
pair('types/recursive', 'type Link={next?:Link,n:number}; const x:Link={n:1,next:{n:§}}', '2', 'false')
pair('types/utility', 'type A=Pick<{a:number,b:boolean},"a">; const n:A={a:§}', '1', 'false')
pair('types/distribution', 'type F<T>=T extends string ? never : T; const x:F<string|number>=§', '2', '"s"')
pair('flow/typeof', 'function f(n:string|number){if(typeof n==="string"){const x:§=n}}', 'string', 'number')
pair('flow/null', 'function f(n:string|null){if(n===null)return; const x:§=n}', 'string', 'number')
pair('flow/in', 'function f(n:{a:number}|{b:string}){if("a" in n){const x:§=n.a}}', 'number', 'string')
pair('flow/instanceof', 'function f(n:Date|string){if(n instanceof Date){const x:§=n}}', 'Date', 'string')
pair(
  'flow/discriminant',
  'type A={kind:"a",a:number}|{kind:"b",b:string}; function f(n:A){if(n.kind==="a")return n.§}',
  'a',
  'b',
)
pair(
  'flow/predicate',
  'declare function isText(x:unknown):x is string; function f(n:unknown){if(isText(n)){const a:§=n}}',
  'string',
  'number',
)
pair(
  'flow/assertion',
  'declare function check(x:unknown):asserts x is string; function f(n:unknown){check(n);const a:§=n}',
  'string',
  'number',
)
pair('flow/assignment', 'function f(n:number|string){n="x";const a:§=n}', 'string', 'number')
pair('flow/exhaustive', 'function f(n:"a"|"b"){switch(n){case "a":return;§} const a:never=n}', 'case "b":return;', '')
pair('flow/optional', 'function f(n:{v:number}|null){const x:§=n?.v}', 'number|undefined', 'number')
pair('flow/definite', 'function f(){let x:number; § return x}', 'x=1;', '')
pair('class/member', 'class A{a=1} const x:§=new A().a', 'number', 'string')
pair('class/private', 'class A{§ a=1} const x=new A().a', 'public', 'private')
pair('class/implements', 'interface A{n:number} class B implements A {n=§}', '1', 'false')
pair('class/abstract', '§ class A{} const a=new A()', '', 'abstract')
pair('class/override', 'class A{f(){return 1}} class B extends A{override f(){return §}}', '2', '"x"')
pair('class/enum', 'enum Color{Red="red"} const c:Color=§', 'Color.Red', '"red"')
pair('lib/async', 'async function f():Promise<string>{return §}', '"x"', '1')
pair('lib/await', 'async function f(){const x:§=await Promise.resolve(1)}', 'number', 'string')
pair('lib/array', 'const x:§=[1,2].map(n=>n.toFixed())', 'string[]', 'number[]')
pair('lib/map', 'const m=new Map<string,number>();m.set("x",§)', '1', 'false')
pair('lib/dom', 'const el=document.createElement("input"); el.value=§', '"x"', '1')

const model = 'export interface User {id:number}'
const api = 'export const value=1'
const from = (files) => ({ files })
pair('modules/value', 'import {value as n} from "./api.js"; const x:§=n', 'number', 'string', from({ 'api.ts': api }))
pair(
  'modules/default',
  'import n from "./api.js"; const x:§=n',
  'number',
  'string',
  from({ 'api.ts': 'export default 1' }),
)
pair(
  'modules/type',
  'import type {User as U} from "./api.js"; const x:U={id:§}',
  '1',
  'false',
  from({ 'api.ts': model }),
)
pair(
  'modules/reexport',
  'import {n} from "./api.js"; const x:§=n',
  'number',
  'string',
  from({ 'api.ts': 'export {value as n} from "./lib.js"', 'lib.ts': api }),
)
pair(
  'modules/star',
  'import {value} from "./api.js"; const x:§=value',
  'number',
  'string',
  from({ 'api.ts': 'export * from "./lib.js"', 'lib.ts': api }),
)
pair(
  'modules/namespace',
  'import * as api from "./api.js"; const x:§=api.value',
  'number',
  'string',
  from({ 'api.ts': api }),
)
pair(
  'modules/declaration',
  'import type {User} from "./api.js"; const x:User={id:§}',
  '1',
  'false',
  from({ 'api.d.ts': model }),
)
pair(
  'modules/generic',
  'import {unwrap} from "./api.js"; const x:§=unwrap({item:1})',
  'number',
  'string',
  from({
    'api.ts': 'import type {Box} from "./model.js"; export function unwrap<T>(box:Box<T>):T{return box.item}',
    'model.ts': 'export interface Box<T>{item:T}',
  }),
)
pair(
  'modules/cycle',
  'import type {B} from "./api.js"; export interface A {b?:B} const b:B={n:§}',
  '1',
  'false',
  from({
    'api.ts': 'import type {A} from "./main.js"; export interface B {a?:A,n:number}',
  }),
)
pair('modules/mts', 'import {value} from "./api.mjs"; const x:§=value', 'number', 'string', from({ 'api.mts': api }))
pair('modules/cts', 'import {value} from "./api.cjs"; const x:§=value', 'number', 'string', from({ 'api.cts': api }))
pair('modules/paths', 'import {value} from "@/api.js"; const x:§=value', 'number', 'string', {
  files: { 'api.ts': api },
  flags: { paths: { '@/*': ['./*'] } },
})
pair('tsx/props', 'function C(p:{n:number}){return <div/>} export const a=<C n={§}/>', '1', 'false', { tsx: true })
pair('tsx/required', 'function C(p:{n:number}){return <div/>} export const a=<C §/>', 'n={1}', '', { tsx: true })
pair('tsx/spread', 'function C(p:{n:number}){return <div/>} const p={n:§};export const a=<C {...p}/>', '1', 'false', {
  tsx: true,
})
pair('tsx/expression', 'const x:number=§; export const a=<div>{x}</div>', '1', 'false', { tsx: true })
pair('config/strictNullChecks', 'const x:string=§', '"ok"', 'null', { flags: { strictNullChecks: true } })
pair('config/noImplicitAny', 'function f(x§){return x}', ':number', '', { flags: { noImplicitAny: true } })
pair('config/exactOptionalPropertyTypes', 'const x:{n?:number}=§', '{}', '{n:undefined}', {
  flags: { exactOptionalPropertyTypes: true },
})
pair('config/noUncheckedIndexedAccess', 'declare const a:number[]; const x:§=a[0]', 'number|undefined', 'number', {
  flags: { noUncheckedIndexedAccess: true },
})
pair('config/noImplicitReturns', 'function f(x:boolean){if(x)return 1;§}', 'return 2;', '', {
  flags: { noImplicitReturns: true },
})
pair('config/strictPropertyInitialization', 'class A {n:number§}', '=1', '', {
  flags: { strictPropertyInitialization: true },
})
pair('config/useUnknownInCatchVariables', 'try{}catch(e){const x:§=e}', 'unknown', 'string', {
  flags: { useUnknownInCatchVariables: true },
})
pair('config/noImplicitOverride', 'class A{n=1} class B extends A{§ n=2}', 'override', '', {
  flags: { noImplicitOverride: true },
})
for (const [id, flags, source] of [
  ['noCheck', { noCheck: true }, 'const x:number="x"'],
  ['looseNull', { strict: false, strictNullChecks: false }, 'const x:string=null'],
  ['looseAny', { strict: false }, 'function f(x){return x}'],
]) {
  cases.push({ id: 'config/' + id, entry: 'main.ts', files: { 'main.ts': source }, valid: true, flags })
}
