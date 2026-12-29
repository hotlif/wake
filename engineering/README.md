# Wake 工程文档

本目录面向 Wake 维护者，记录当前实现、目标契约、工程门禁和历史证据。实现状态以源码、Cargo/npm
清单、测试与 CI 配置为事实来源；目标、路线图和历史记录不代表当前已经支持的能力。

## 仓库目录

| 目录 | 用途 |
| --- | --- |
| `crates/` | [Rust 主工作区](../Cargo.toml)，包含编译器、CLI、原生绑定和各项服务 |
| `npm/`、`editors/` | [Yarn 工作区](../package.json)，包含 JavaScript 包、平台包和 VS Code 扩展 |
| `fixtures/`、`benchmarks/` | [端到端项目](../fixtures/README.md)和性能实验的输入、脚本与预期结果 |
| `fuzz/` | [独立 Cargo 工程](../fuzz/Cargo.toml)，用 `cargo +nightly fuzz run lex` 深度测试词法分析器。日常测试运行[轻量随机用例](../crates/wake_ecma_lexer/tests/fuzz_smoke.rs) |
| `scripts/`、`.github/workflows/` | [工程脚本](#工程脚本)及调用它们的 CI 和发布流程 |
| `docs/`、`engineering/` | [用户文档与维护者文档](#文档边界) |

根目录的 `target/` 与 `fuzz/target/` 分别存放两个 Cargo 工作区的构建产物，可独立清理。
`fuzz/corpus/` 和 `fuzz/artifacts/` 可能包含有价值的测试输入和崩溃样例。
整理 `.tmp/` 时按[任务目录](TESTING.md#本地临时产物)逐项确认，保留仍在使用的工作树和验证记录。

## 按任务查阅

以下是导航索引，不要求依次通读。先从任务涉及的源码、清单和测试定位，只查阅需要的主题；
验证范围见 [TESTING.md](TESTING.md#验证范围与结果复用)，持续任务与证据复用约定见 [AGENTS.md](../AGENTS.md#控制重复工作)。

| 要解决的问题 | 文档入口 | 内容边界 |
| --- | --- | --- |
| 功能归哪个 crate，依赖如何流动 | [ARCHITECTURE.md](ARCHITECTURE.md) | 当前分层、所有权和构建数据流 |
| 编译、打包、增量与缓存如何实现 | [DESIGN.md](DESIGN.md) | 实现机制与局部设计；分层归属回链架构文档 |
| 浏览器如何并行加载和缓存分片 | [ASSET-DELIVERY.md](ASSET-DELIVERY.md) | V8.4 入口计划、WKM3 格式、发布与验证 |
| 一项变更需要运行哪些检查 | [TESTING.md](TESTING.md) | 按影响范围选择本地、CI、Miri/Loom 与发布门禁 |
| 如何测量性能、比较优化结果 | [PERFORMANCE.md](PERFORMANCE.md) | 测量方法、工作量门禁及注明环境的历史样本 |
| Lint 做到哪一步、规则如何验收 | [LINT.md](LINT.md) | P0–P7 状态、规则契约与验证要求 |
| Crab CSS 如何编译与集成 | [CRAB_CSS.md](CRAB_CSS.md)、[CRAB_UI_INTEGRATION.md](CRAB_UI_INTEGRATION.md) | CSS API、静态求值、样式产物、组件迁移桥与 PnP |
| CSS 编辑器与语言服务如何工作 | [CSS_LANGUAGE_SERVICE.md](CSS_LANGUAGE_SERVICE.md) | 文档模型、协议、资源限制与分发 |
| 为什么采用某项架构约束 | [decisions/README.md](decisions/README.md) | 按领域检索 ADR 的状态、证据与替代关系 |
| 后续还有哪些工作、何时算完成 | [ROADMAP.md](ROADMAP.md) | 仅列待办和验收条件，按优先级排列 |
| 如何理解源码中的迁移或阶段引用 | [COMPATIBILITY.md](COMPATIBILITY.md)、[PLAN.md](history/PLAN.md) | M1–M8 兼容决策和历史 Phase/Gate 索引 |
| 查找过去的审计、实施或发布结果 | [AUDIT.md](history/AUDIT.md)、[Lint 实施记录](history/LINT_IMPLEMENTATION.md)、[releases/](releases/) | 指定版本和代码状态下的证据，不作为当前能力清单 |

可执行 crate 边界以 [architecture-boundaries.json](architecture-boundaries.json) 为唯一事实来源，通过 `corepack yarn architecture:check` 校验；叙述性文档只解释边界意图，不复制规则。

`manifests/` 集中存放测试和发布共用的清单：[浏览器验证矩阵](manifests/system-browser-conformance.json)、[测试运行时来源](manifests/test-runtime-sources.json)、
[Test262 选择与来源](manifests/test262-es2024.json)。用途和运行方式统一见 [TESTING.md](TESTING.md)，避免在导航页复写版本与平台清单。

## 工程脚本

从仓库根运行 [package.json](../package.json) 中的 Yarn 命令。按任务选择[验证入口](TESTING.md#工程命令的范围)。
根脚本负责跨包操作、开发入口和发布流程。单包任务放在所属 workspace，独立工具和 CI 专项检查直接调用文件。
测试文件与实现放在同一目录。新增脚本测试时，将其接入对应的 Yarn 命令或 CI 作业，
并在 [TESTING.md](TESTING.md#工程命令的范围) 标出所需产物。

| 目录 | 用途 |
| --- | --- |
| `scripts/architecture/` | 架构边界、运行时依赖和技能检查 |
| `scripts/docs/` | 文档内容、构建产物和 UI 测试 |
| `scripts/build/` | 浏览器编译器构建、V8 归档准备、嵌入依赖解析和测试程序组装 |
| `scripts/release/` | 版本同步、打包、外部 npm 项目验证与发布 |
| `scripts/conformance/` | Yarn PnP、组件、浏览器、TypeScript 和 Test262 兼容性检查 |
| `scripts/lint/` | Lint 迁移报告、扩展、语言服务与真实项目测试 |
| `scripts/performance/` | 启动检查、性能对比、历史报告与测试数据 |
| `scripts/shared/` | [原生平台清单](../scripts/shared/native-platforms.mjs)、Cargo.lock 解析、测试运行时来源、原生包校验和 TypeScript 工具 |

浏览器跨版本缓存实验位于 `benchmarks/browser-cache/`，运行和复算方法见 [ADR 0094](decisions/0094-browser-cache-stable-chunks.md)。

## 文档边界

- `docs/` 面向 Wake 使用者，会进入 Wake Docs 路由和搜索索引。
- `engineering/` 面向维护者，不参与产品文档站构建。
- crate 级 rustdoc 说明局部不变量；跨 crate 的约束在本目录维护。
- `README.md` 与 npm README 只保留安装、入口和稳定导航，不复制完整参考内容。
- `ROADMAP.md` 只维护未完成任务和验收条件。完成后删除条目，持续检查移到 [TESTING.md](TESTING.md)，专题文档维护详细契约，ADR 维护长期架构依据。`proposed` ADR 不作为当前边界。
- `history/`、`releases/` 和性能历史章节保留时点证据；当前状态变化时更新对应主文档，不改写旧记录以冒充新验证。

## 更新规则

- 所有可观察行为变更遵循 [文档、测试、实现顺序](TESTING.md#工作顺序)：先明确权威文档或契约，再以失败测试证明缺口，
  最后编写最小实现并运行风险匹配的门禁；代理执行约定见[根级 `AGENTS.md`](../AGENTS.md)。
- 修改公开 Node API 时同步更新 `npm/wake/types/index.d.ts`、测试和用户 API 参考。
- 修改 CLI 或配置字段时同步更新 CLI/配置参考并运行 `corepack yarn docs:check`。
- 修改 crate 边界、缓存身份、并发协议或发布矩阵时同步更新对应工程文档。
- 修改机器边界时必须引用一份已进入 decisions 索引的 `accepted` ADR，并运行 `corepack yarn architecture:check`。
- 性能结论必须包含命令、提交、工具链和环境；没有可复现数据时只描述方法。
- 每个发布系列复核一次历史审计中的风险。新审计放入 `history/`，只记录可由源码、测试或命令复现的事实，推断必须显式标注。
- 新增专题文档时补齐本页入口；迁移内容时更新相对链接并保留仍被引用的章节锚点。纯文档检查见 [TESTING.md](TESTING.md#1-5-文档)。
