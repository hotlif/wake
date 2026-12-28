# ADR 0120: 按模块使用情况加载 ECMAScript 补丁

- Status: proposed
- Date: 2026-12-24

## Context

旧浏览器既存在语法差异，也可能缺少内建 API。把目标环境缺少的全部 API 放在入口会扩大首屏依赖。

## Decision

wake_browserslist 在解析目标时计算缺失 API 位集。wake_transform_ecma_polyfill 访问模块 AST，将使用点和目标缺口取交集，按依赖顺序生成静态导入。@crab-dev/wake-polyfill 为每个稳定模块提供独立入口，运行时使用锁定版本的 core-js。

## Invariants

- 默认关闭。只接受 usage 或 false，禁止全量入口。
- 编译分析只运行 Rust。普通构建不读取兼容性数据文件。
- 使用现有依赖图处理分包和去重。补丁运行时代码跳过自身的注入。
- 模块和目标指纹包含启用后的缺失位集，切换目标或开关需要重新计算依赖。

## Evidence

解析测试覆盖各年度代表性 API 和作用域。分包测试覆盖目标切换、并发加载以及压缩产物。运行时逐项验证命令见 [@crab-dev/wake-polyfill](../../npm/wake-polyfill/README.md)。

## Consequences

应用需要声明运行时包。动态键可能漏判，接收者未知时可能多引入同名 API。补丁会修改全局环境。

## Validation

运行 wake_ecma_parser 和 wake_bundler 的 polyfill 测试、wake_browserslist 的 core_js 测试及运行时逐入口对照。用 parser 基准比较关闭和 usage 两种模式。

## Supersedes

None.

## Removal plan

先关闭 env.polyfill 并重新构建依赖图，再移除应用的运行时包。确认不再产生相关导入后可移除解析调度和转换包。
