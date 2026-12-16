# ADR 0107: Federation 浏览器请求的同源凭据

- Status: accepted
- Date: 2026-12-16

## Context

私有预览用 Cookie 保护同源静态文件。页面可以读取发布锁，但内置加载器显式省略凭据，
读取 Manifest 时会收到 401。只修复清单请求仍会在资源预检时失败。

## Decision

浏览器内置加载器对组件描述、Manifest、资源预检和失败诊断统一使用 Fetch 的
`same-origin` 凭据模式，与原生脚本、样式及预加载标签的 `crossorigin="anonymous"` 一致。

## Invariants

凭据以页面源为界。允许的远程源仍不能获得跨源凭据。Fetch 继续拒绝重定向。
生产锁、资源大小、MIME 和 SHA-384 校验保持不变。

## Evidence

`npm/wake/src/federation.ts` 负责清单、预检与诊断。
`npm/wake/src/federation-component-loader.ts` 读取组件元数据并复用预检。
本地 Chrome 预览中，修复前同源清单返回 401。修复后清单和三个资源的 HEAD、GET 共七个请求
都携带了测试 Cookie。只改变远程端口后，七个请求均未携带 Cookie。

## Consequences

同源静态服务可以按登录会话授权。跨源服务仍需支持匿名 CORS 请求。
自定义 transport 自行决定凭据策略。

## Validation

- `corepack yarn workspace @crab-dev/wake test:federation`
- `corepack yarn workspace @crab-dev/wake test:federation:browser`
- `cargo test --locked --offline -p wake_test --test federation_chromium -- --ignored --nocapture --test-threads=1`

## Supersedes

None.

## Amends

- [ADR 0087](0087-federation-production-preflight.md): 直接 GET 预检允许浏览器携带同源凭据。

## Removal plan

None.
