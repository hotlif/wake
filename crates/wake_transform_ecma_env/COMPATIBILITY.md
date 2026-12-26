# 与 Babel 的逐项对照

保留 Chrome 69 仍需转换的样例。选取 @babel/compat-data 的 `transform-*` 条目，排除面向 ES3 的 member-expression-literals、property-literals 和 reserved-words。每项使用一个针对性样例，以 Chrome 版本为编译目标。Babel 使用 @babel/core 7.29.21 和 @babel/preset-env 7.29.20，关闭模块改写和外部配置。Wake 使用 `transpile_module`，保留 ESM。

每个样例分别在 Node.js 24.22.3 中作为原生 ESM、Babel 产物和 Wake 产物执行。三种输入的观察结果一致。表格中的“转换”只说明这一项样例通过对应语法检查，不能推导出整个 ES 版本或整个插件均已覆盖。Chrome 列指定编译目标，没有使用对应版本的浏览器执行。

| 年份 | Babel 转换名（省略 transform-） | Chrome | Wake | 共同输出 |
| --- | --- | ---: | --- | --- |
| 2020 | `optional-chaining` | 70 | 转换 | `2` |
| 2020 | `nullish-coalescing-operator` | 70 | 转换 | `0 1` |
| 2020 | `export-namespace-from` | 70 | 转换 | `4` |
| 2021 | `numeric-separator` | 70 | 转换 | `1000 65535` |
| 2021 | `logical-assignment-operators` | 70 | 转换 | `1 4` |
| 2022 | `class-static-block` | 90 | 转换 | `4` |
| 2022 | `class-properties` | 70 | 转换 | `3` |
| 2022 | `private-methods` | 70 | 转换 | `4` |
| 2022 | `private-property-in-object` | 80 | 转换 | `true` |
| 2024 | `unicode-sets-regex` | 100 | 转换 | `true` |
| 2025 | `regexp-modifiers` | 120 | 转换 | `true` |
| 2025 | `duplicate-named-capturing-groups-regex` | 120 | 转换 | `b` |
| 2026 | `explicit-resource-management` | 120 | 转换 | `1,2` |

## 如何解读结果

- 13 个样例的目标语法均已转换。ES2023 在此清单中没有单独的语法转换项。
- 普通数值字面量、字符串 Unicode 转义和 JSON 行分隔符由现有解析与生成流程规范化，不需要额外扫描。
- `export-namespace-from` 还验证了重新导出的命名空间中 default 的值。其余样例只比较本例可观察的输出，没有推断所有异常、反射和原型行为等价。
- 默认构建和测试不加载 Babel。Rust 集成测试见 [env_legacy.rs](../wake_compiler/tests/env_legacy.rs) 和 [env.rs](../wake_compiler/tests/env.rs)，打包与压缩测试见 [minify.rs](../wake_bundler/src/tests/minify.rs)。

## 样例

### optional-chaining

```js
const o={x:2,f(){return this.x}};console.log(o?.f?.())
```

### nullish-coalescing-operator

```js
let i=0;const a={get x(){i++;return 0}};console.log(a.x??4,i)
```

### export-namespace-from

```js
export * as foo from "data:text/javascript,export default 4";
```

### numeric-separator

```js
console.log(1_000,0xFF_FFn)
```

### logical-assignment-operators

```js
let i=0;const a=[0];a[i++]||=4;a[0]??=3;console.log(i,a[0])
```

### class-static-block

```js
class C{static{this.x=4}}console.log(C.x)
```

### class-properties

```js
class C{x=2;y=this.x+1}console.log(new C().y)
```

### private-methods

```js
class C{#f(){return 4}g(){return this.#f()}}console.log(new C().g())
```

### private-property-in-object

```js
class C{#x;static check(a){return #x in a}}console.log(C.check(new C()))
```

### unicode-sets-regex

```js
console.log(/[[a-z]&&[b-d]]/v.test("c"))
```

### regexp-modifiers

```js
console.log(/(?i:ab)z/.test("Abz"))
```

### duplicate-named-capturing-groups-regex

```js
console.log(/(?<x>a)|(?<x>b)/.exec("b").groups.x)
```

### explicit-resource-management

```js
const a=[];function f(){using x={[Symbol.dispose](){a.push(2)}};a.push(1)}f();console.log(a.join())
```
