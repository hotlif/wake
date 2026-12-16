# ADR 0105: 可选的入口样式热替换

- Status: accepted
- Date: 2026-12-15

## Context

修改样式时整页刷新会丢失正在编辑的表单和面板状态。开发服务已经拥有提交前后的完整产物。

## Decision

普通应用启动时可用实验选项 `WAKE_DEV_CSS_HOT=1` 选择提取入口 CSS。在同一发布事务内比较新旧产物。
仅当唯一的入口样式表换名，其他资源、脚本和 HTML 除对应链接外相同时，
通过原有 WebSocket 发送含新旧链接的 style 消息。默认更新、Docs 和 Federation 保持原协议。

## Invariants

失败候选不发布。客户端只替换当前挂载的同源链接。连续消息的新旧链接首尾相接时，
保留已生效的表，只加载最新候选。过期回调不得改变 DOM 或触发刷新。
错误恢复、链接歧义、更新断档和最新候选加载失败都整页刷新。
不执行新 JavaScript，import.meta.hot 仍为 false。

## Evidence

见 crates/wake_dev_server/src/lib.rs 的发布判定和客户端，以及 docs/app/live-reload.mdx。

## Consequences

显式启用时需要额外的样式表请求。只加载脚本的消费者应使用默认模式。切换模式后重新打开页面。

## Validation

运行 `cargo test -p wake_dev_server --lib`。设置 `WAKE_DEV_CSS_HOT=1` 后运行
`cargo test -p wake_test --test app_browser_conformance chromium_reloads_an_aot_dom_app_once_and_resets_state -- --ignored`，
连续编辑和重叠加载时均应保留状态和焦点，脚本编辑重置状态。

## Supersedes

None.

## Amends

- [ADR 0030](0030-live-reload-capability-boundary.md): 显式启用时入口样式单独变化的消息和客户端行为

## Removal plan

若移除此实验，删除启动时的选择、style 消息和客户端分支，恢复默认整页刷新。
