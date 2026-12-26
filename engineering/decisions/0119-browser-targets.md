# ADR 0119: 共享浏览器目标和 ECMAScript 能力数据

- Status: proposed
- Date: 2026-12-24

## Context

项目配置解析 Browserslist 查询，语法转换另行维护版本门槛。API 补丁判断需要共享目标版本、范围下限和缓存身份。

## Decision

由 wake_browserslist 管理目标模型、查询适配和静态兼容表。wake_config 负责文件发现并启用 query。
wake_transform_ecma_env 只依赖静态能力表，保留现有导出路径。目标环境和语法转换分开维护。
语法和 API 位集合分别计算，允许调用方在同一目标下复用结果。

## Invariants

- 目标模型不依赖 AST、编译器、项目配置或打包器。
- 纯语法路径不扫描 API 表。生成数据的维护命令不进入普通构建。
- 未知目标保守处理。表内容改变时目标指纹改变。

## Evidence

旧表和新表在六种引擎的 14,496 个数字版本上生成相同语法位集。
tests/core_js.rs 按 18 组目标比较 core-js-compat 的完整稳定模块清单摘要。

## Consequences

新增静态数据和独立更新步骤。Wake 既有语法门槛与 Babel 的差异需要在升级时复核。
查询版本数据继续使用已锁定的 Rust 依赖，避免重复保存市场份额数据。

## Validation

- cargo xtask update-browserslist --check
- cargo test --locked --offline -p wake_browserslist -p wake_config -p wake_transform_ecma_env
- corepack yarn architecture:test
- corepack yarn architecture:check

## Supersedes

None.

## Removal plan

原有 BrowserTarget 和 TargetEnv 导出保留，旧手写表已经删除。
以后更换数据源时先对比相同查询的目标、位集及指纹，避免多个生产路径并存。
