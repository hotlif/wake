# ADR 0124: 组件库导出的 CSS 变量元数据

- Status: proposed
- Date: 2026-12-28

## Context

库的 JavaScript 导出 CSS 自定义属性名。将 `createVar('red')` 改成 `createVar('blue')` 不会改变该属性名，类型声明也不记录默认值。仅凭字符串无法区分变量和普通文本。

## Decision

`wake_bundler` 从入口静态导出生成版本 1 的 `css/index.meta.json`，`wake_app` 将其与现有库产物一起提交。
`variables` 按公开导出名索引，每项记录属性名 `key` 和已经求值的 CSS 默认值 `fallback`，无默认值用 `null`。
对象和数组通过 `members` 递归记录含变量的成员，键为属性名或数组下标。只恢复 JavaScript 已证明的静态值，沿用原有的逃逸与写入检查。
消费方根据实际解析到的 `esm/<入口>.mjs` 或 `dist/<入口>.mjs` 定位 `css/<入口>.meta.json`，在传播导出前核对名称和字符串值，再恢复静态变量。

## Invariants

只有公开的变量生成记录。没有变量时省略文件。元数据不产生运行时请求。应用每次静态求值读取当前输入，沿用 ADR 0093 的缓存边界。

## Evidence

`wake_app` 的 `library_css_variables_survive_package_boundaries` 覆盖三个包和转导出。
`wake_bundler` 的 `css_in_js_reloads_published_variable_metadata` 固定 JavaScript，仅改变默认值。

## Consequences

发布者需要同时分发 ESM 和元数据。旧包、未知版本或不匹配的记录保留原有求值结果。只有旧包重新构建后才能恢复丢失的信息。

## Validation

运行上述两项测试和库构建测试，用 npm 包验证消费者无需访问源码。

## Supersedes

None.

## Removal plan

若更换传输格式，保留版本 1 读取能力直至旧包迁移，并用同一跨包样例比较生成的 CSS。
