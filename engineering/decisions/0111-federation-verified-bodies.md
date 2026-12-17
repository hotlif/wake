# ADR 0111: Federation 校验正文的页面内复用

- Status: proposed
- Date: 2026-12-17

## Context

ADR 0087 的生产预检只共享成功状态。验证 GET 之后，禁用 HTTP 缓存或 no-store 会让
顺序安装的原生节点逐个重新下载。ADR 0108 中的并行预检仍会遇到这个问题。

## Decision

内置浏览器 transport 在同源 HTTPS verified-get 成功后短暂保留正文。沿用预检身份，
总容量限制为 64 MiB。打包器标记可用对象 URL 的脚本，并通过执行上下文读取发布地址。
加载器为每次安装创建临时对象 URL，原生节点继续执行 SRI 和 CSP 检查。

## Invariants

锁、资源闭包、大小、MIME 与 SHA-384 检查先于复用。原地址保留执行归属，临时别名在
完成、失败和取消时撤销。样式依次附着，按需导入不提前执行。旧脚本、可能依赖基址的 CSS、
超限和浏览器拒绝的对象 URL 使用原地址。HEAD、跨源、开发和自定义 transport 保持原语义。

## Evidence

见 npm/wake/src/federation.ts、crates/wake_bundler/src/incremental.rs 及
npm/wake/test/federation-dynamic.browser.mjs 的服务端计数。

## Consequences

下载并行度沿用六项上限。页面以有限的内存换取正文单次传输，节点地址可能为 blob URL。
当页面策略只允许原地址时仍依赖 HTTP 缓存。

## Validation

运行 wake_bundler 的 Federation 测试、test:federation 和 test:federation:dynamic。
从服务端验证真实正文次数，检查两个 ShadowRoot 的样式顺序、按需加载、损坏响应及重试。

## Supersedes

None.

## Removal plan

旧容器和旧宿主在 v1 兼容期持续支持原地址加载。
