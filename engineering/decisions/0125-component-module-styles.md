# ADR 0125: 组件样式跟随模块

- Status: proposed
- Date: 2026-12-30

## Context

组件库聚合样式丢失子路径归属，导致只使用指示器也必须加载整个包。

## Decision

Library Build 沿用 JS 模块相对路径，每个有样式的模块生成一份静态 CSS，两个 JS 格式共享。
AutoImportStyle 根据包名和路径建立关联。应用复用模块身份、存活分析和分块顺序。

## Invariants

纯转导入口不复制子模块样式。自动关联不反向保活未使用组件。显式导入和自动关联共享资源身份。

## Evidence

见 wake_bundler 的 library.rs、incremental/styles.rs 和 tests/css.rs。

## Consequences

组件库需重新构建并发布整个 css 目录。其他工具需要自行识别路径约定。

## Validation

运行 wake_bundler 的 css 和 library 测试，检查冷构建、增量和共享依赖。

## Supersedes

None.

## Removal plan

移除默认的整包样式聚合，不保留迁移桥接。
