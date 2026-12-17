# ADR 0112: Federation 生产资源调度与压缩发布

- Status: proposed
- Date: 2026-12-17

## Context

每次按六个名额分批预检，十个启动文件和十一个动态文件各多等一次往返。
独立锁和清单还需要两次往返。调用方已有以可信锁指针切换整代资源的流程。

## Decision

生产同源 verified-get 小资源可在普通六个名额之外使用六个额外名额。省流量与慢速网络沿用六个。
Node 发布工具消费 v1 原产物，在内存中准备编码版本及携带清单原文的锁。部署方继续负责切换指针。

## Invariants

共享队列保留去重、启动优先、取消和重试。额外并发只覆盖不大于 256 KiB 的验证请求。
混合队列中，小文件可占用扩展名额，普通请求最多六个，合计最多十二个。先到的小文件不能让普通名额闲置。
内容编码不改变资源身份。内嵌原文仍受大小、锁定摘要、构建与完整闭包约束。失败不得静默换源。
已有独立锁及开发模式继续走原加载流程。外部构建的授权仍由宿主决定。

## Evidence

见 npm/wake/src/federation.ts、federation-delivery.ts 与生产浏览器请求计数。

## Consequences

生产发布多占用压缩时间和内存。服务端须正确协商编码和 Vary。锁内容增大，省去一次清单往返。

## Validation

运行 test:federation、test:federation:dynamic、类型和架构检查。用 300 ms 往返验证单个和六个挂载。

## Supersedes

None.

## Removal plan

v1 保留独立清单和无内嵌清单的锁。无强制迁移。
