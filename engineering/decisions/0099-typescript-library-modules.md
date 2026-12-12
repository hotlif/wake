# ADR 0099: npm 包的单份 TypeScript 模块构建

- Status: proposed
- Date: 2026-12-12

## Context

CSS 的两份脚本需要手工同步。AOT DOM 的 JSX 工厂和挂载入口依赖同一个符号，
Wake 的两个 Node 入口也要共享原生绑定和构造函数。分别打包会产生多份模块状态。

## Decision

三个工作区每个模块只维护一份 `src/**/*.ts`。Rust CLI 引导构建，`wake_app` 读取
`wake.library.json`，`wake_bundler` 按实际发布路径重写依赖和生成入口，静态检查交给 TypeScript。
库构建复用已有的精确文件提交事务。对外类型统一使用 `.d.ts`，包的 `type: module`
和条件导出继续指定 ESM 子路径。拟调整 ADR 0029 决策 5 中对声明文件扩展名的约束。

## Invariants

- 同一逻辑入口不再按模块格式拆源码。Node 双入口桥接同一份 CommonJS 实现。
- CSS 的声明由现有声明后端生成。编译器语义、测试环境与原生接口允许显式声明。
- 单入口命令的产物和返回值保持不变。多入口失败时保留上次成功写入的文件。

## Evidence

见 `crates/wake_app/src/library/modules.rs`、`scripts/build/build-libraries.test.mjs` 与三个工作区的消费测试。

## Consequences

把生成入口和自动生成的 CSS 声明放在 Git 忽略的 `dist/`，手写声明放在 `types/`。
首次检出先构建工具包，再编译消费这些文件的 Rust 测试。CI 在隔离目录重建并逐文件比对，
后续作业使用同一次运行生成的模块。
直接引用未导出的历史声明文件名需要迁移到包子路径。

## Validation

运行 `yarn npm:build:check`、`yarn npm:typecheck`、运行时测试和独立 tarball 消费测试。

## Supersedes

None.

## Removal plan

移除手写的 ESM 转发文件及 CSS 的双份实现。版本脚本只同步版本常量，CI 核对最终文件。
