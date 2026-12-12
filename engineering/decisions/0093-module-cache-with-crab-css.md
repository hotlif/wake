# ADR 0093: Crab CSS 模块的持久缓存复用边界

- Status: accepted
- Date: 2026-12-11

## Context

一个 Crab CSS 请求会让整张图跳过优化器保留请求和模块代码的磁盘读取。原有缓存键没有记录
导入的静态值、样式种子和注入方式，发射记录也没有保存独立样式与 CSS 诊断。

## Decision

`wake_bundler` 以解析器产生的原始请求识别直接引用 Crab CSS 的模块。这些模块复用扫描摘要，
但不读写其优化器保留请求、模块代码和映射的磁盘记录。其他模块沿用 ADR 0034 的键、格式与事务。

样式静态求值和 JavaScript 发射分别决定所需工作。由直接引用模块沿静态导入及转导边收集求值范围。
范围内即使复用 JavaScript，也应从本轮输入获得求值所需的语法树。保持原有遍历顺序和环处理语义。

## Invariants

- 缓存启用与否不改变样式、诊断、模块代码、映射和分块。每次新构建仍读取并验证真实输入。
- 动态导入和 CommonJS 请求不会仅因上游的 CSS 求值而触发语法树恢复。
- 继续使用同一编译流程和缓存格式。样式求值结果、源码和进程内模块编号不会进入磁盘缓存。

## Evidence

`crates/wake_bundler/tests/performance_invariants.rs` 对照跨会话任务数、修改前后的样式和无缓存产物。
`npm/wake/test/api.test.mjs` 检查公开构建统计和产物。

## Consequences

混合项目中的普通模块可跳过重复优化和发射。直接引用 Crab CSS 的模块在新进程中仍需编译。
静态依赖范围较大的项目仍有解析成本。旧缓存中已有的样式模块记录不参与复用。

## Validation

- `cargo +1.95.0 test -p wake_bundler --test performance_invariants`
- `cargo +1.95.0 test -p wake_bundler --lib`
- `yarn workspace @crab-dev/wake test:addon`
- `yarn architecture:check`

## Supersedes

None.

## Removal plan

没有临时兼容分支。若将来持久化样式模块，需要同时覆盖静态求值身份、诊断与样式产物。
