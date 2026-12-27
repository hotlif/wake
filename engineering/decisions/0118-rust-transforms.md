# ADR 0118: Rust 单模块转换与借用边界

- Status: proposed
- Date: 2026-12-24

## Context

AOT DOM 的绑定计划借用当前解析代的语法节点。Crab CSS 同时产生结构编辑和样式，应用与库曾分别复制编辑逻辑。
两者需要不同的链接事实，且共享同一份已解析的程序。

## Decision

在平铺的 crates 目录中以 wake_transform 定义静态 Rust 调用契约。转换借用 Program 和同一解析器的 Interner，
由调用方在已有阶段传入语义模型或静态值等事实。关联输出允许借用 AST，禁止将借用结果带入持久缓存。
第一步保留现有调用位置。wake_transform_aot_dom 规划读取、导出和合成绑定，typed lowering 分配 IR 符号。
wake_transform_css_in_js 选择应用或库的求值策略，生成结构编辑、诊断及样式更新。共享求值与编辑器分析留在 wake_css_in_js。
后续只有在独立宿主验证通过后才考虑进一步抽离 lowering 或调整注册方式。

TypeScript 的转换时机更早。解析器消费类型语法并保留声明、依赖和源码事实，
wake_transform_typescript 按成员接收枚举和命名空间，直接在同一个 arena 中生成 JS 节点。
参数属性与模块赋值也在解析时转换。此时尚无完整 Program，使用专用构建器，避免构造中间 TS 树。

## TypeScript 和 JSX

参照 [TypeScript 7.1.2 的转换顺序](https://github.com/microsoft/TypeScript/blob/v7.1.2/tsc/internal/transformers/chain.go)，
分别实现 TypeScript 和 JSX 转换。Wake 通过 `SyntaxTransform<Input>` 在解析期间静态调用，
使 TSX 可以去掉类型并保留 JSX，也可以在同一次解析中生成 JS。独立的 `wake_typescript_checker`
在优化前使用保留的类型信息和模块语义绑定。参考 7.1.2 的
[别名和调用](https://github.com/microsoft/TypeScript/blob/v7.1.2/tsc/internal/checker/checker.go)、
[泛型推导](https://github.com/microsoft/TypeScript/blob/v7.1.2/tsc/internal/checker/inference.go)、
[结构关系](https://github.com/microsoft/TypeScript/blob/v7.1.2/tsc/internal/checker/relater.go)和
[分支收窄](https://github.com/microsoft/TypeScript/blob/v7.1.2/tsc/internal/checker/flow.go)。
应用打包使用扫描得到的静态边并单独解析已擦除的具名类型导入。源文件之间只交换独立的类型及签名，
不跨模块传递局部符号编号。叶子可在解析时检查，导入方按后序检查并复用最近一次相同导入签名的结果。
参考 7.1.2 [程序复用和文件绑定](https://github.com/microsoft/TypeScript/blob/v7.1.2/tsc/internal/compiler/program.go)
中的 `ReuseProgram`、`bindSourceFiles` 及检查器的 `getUnionTypeEx`。
Wake 将 `BoundModule` 关联到解析代次。依赖变化无需重做本文件的绑定，但每次复查都会新建类型解析表，
防止同名导入或泛型参数复用另一环境的类型。具名导入、类型导入和转导按源名称比较，通配符按全部导出比较。
环路最多执行三轮，未解析的反向引用按未知处理。磁盘扫描摘要没有类型信息，需要时会重新取得 AST。
本实现不提供完整的 tsc 项目检查。

项目根目录的 `tsconfig.json` 支持注释和尾逗号。读取 `compilerOptions` 中的
`noCheck`、`jsx`、`jsxImportSource`、`jsxFactory`、`jsxFragmentFactory` 和 `strictNullChecks`。
仅在未指定 `strictNullChecks` 时使用 `strict` 决定空值检查。Wake TOML 不重复提供这些选项。
这里不处理 extends、references、paths、target 或 module。

## Invariants

遵守 ADR 0095 的单次解析和符号身份约束以及 ADR 0093 的跨模块失效边界。编辑仍由编译器验证。
模块缓存键包含检查和 JSX 设置。样式缺席、删除和替换必须可区分。
公共契约不引用具体转换、模块图或产品配置。

## Evidence

使用 `node scripts/conformance/check-transform-typescript.mjs /path/to/tsc` 校验 7.1.2 诊断样本。
`cargo test -p wake_compiler --test transpile` 使用相同样本测试 Rust 实现。

crates/wake_bundler/src/tests/css_in_js.rs 的联合用例覆盖 TSX 状态绑定、静态导入和增量 CSS。
crates/wake_compiler/tests/aot_golden.rs 固定已有输出。
crates/wake_transform_typescript/tests/lowering.rs 覆盖枚举绑定来源与内联类型擦除。
crates/wake_bundler/src/tests/typescript.rs 在 Node 中验证模块副作用和运行时构造。

## Consequences

两种输出保留静态类型，无需动态 ABI 或可变 AST。第一步仍由原生宿主直接选择具体实现，
尚未提供可配置插件列表。改变插件集合或顺序前须将其纳入构建与缓存身份。

## Validation

- cargo test --offline -p wake_compiler -p wake_transform_aot_dom -p wake_transform_css_in_js
- cargo test --offline -p wake_bundler --lib
- cargo test --offline -p wake_ecma_parser -p wake_transform_typescript
- corepack yarn architecture:test
- corepack yarn architecture:check

## Supersedes

None.

## Removal plan

保留 wake_compiler_core::TransformEdits 的原导出路径。若后续迁移注册位置，
在开发和单次构建产物等价后一起移除直接调用点，禁止双重执行。
