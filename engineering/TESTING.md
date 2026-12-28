# Wake 测试与质量门禁

本文区分本地按影响范围选择的验证与 CI、发布完整门禁。命令应从仓库根运行；选中的测试需要原生
Node 绑定或 JavaScript 测试 host 时，先确认产物与当前相关源码、依赖和构建配置一致。缺失或过期时
执行 `corepack yarn native:build`；输入未变且已验证的本地产物可以复用。发布产物仍遵循第 6 节要求。

按变更选择：[验证范围与复用](#验证范围与结果复用) · [Rust](#1-2-rust) · [JavaScript 与包消费](#1-3-javascript-依赖与包消费) ·
[Lint](#1-4-lint) · [文档](#1-5-文档) · [CSS 编辑器](#1-6-crab-css-编辑器)。
需要扩大验证时再查 [CI 矩阵](#2-ci-矩阵)、[回归矩阵](#3-回归矩阵)、[Miri/Loom](#4-miri-与-loom-分工)、
[Benchmark](#5-benchmark-门禁) 和 [发布门禁](#6-发布门禁)。

## 工作顺序

文档定义预期，测试证明预期，实现满足预期。任何会改变公开或内部可观察行为、契约、诊断、持久化产物、构建或 CI 策略、架构不变量的工作，按以下顺序进行：

1. 先定位最接近的权威文档或契约。现有材料已经准确表达预期时只需引用并复核；否则先起草或更新对应材料。用户行为写入 `docs/` 或相应公开参考，局部内部不变量写入 crate rustdoc 或工程文档，长期架构意向先写 `proposed` ADR，普通未来事项写入 [ROADMAP.md](ROADMAP.md)。`proposed` ADR 不得作为当前边界或机器策略依据；描述当前状态的文档可以在工作树中先行起草，但只能随对应测试和实现组成完整变更后提交或交付，不得提前发布为已支持能力。
2. 再新增或调整表达预期的最小测试或 fixture，并运行确认它因目标缺口失败。已有精确失败测试时先复现，不重复新增同类测试。
3. 最后编写最小实现，先让聚焦测试转绿，再按本文件选择与风险匹配的门禁。完整变更交付时，文档、测试和实现必须一致。

行为保持重构先运行现有聚焦测试建立基线，仅在存在覆盖缺口时补测试。纯文档、纯测试、只读审查、格式或版本同步不要求制造失败测试。行为缺陷无法稳定复现时先构造最小复现；仍不能复现则在修改实现前报告阻塞。

## 工程命令的范围

以下命令从仓库根执行。根命令用 `corepack yarn <命令>`，单包任务用
`corepack yarn workspace <包名> <命令>`。先选要验证的结果，再准备它需要的产物。

| 任务 | 入口 | 范围和前置条件 |
| --- | --- | --- |
| 生成 npm 模块 | `npm:build` | 构建 CSS、AOT DOM 和 Wake，同时同步内嵌的 Federation 运行时 |
| 生成原生产物 | `native:build` | 离线构建当前平台的 npm 原生启动器、测试宿主和共享引擎，组装到本地 `dist` |
| 生成浏览器产物 | `browser:build` | 构建 npm 包中的 WASM，需要 wasm32 目标 |
| 检查生成文件 | `npm:build:check` | 在临时目录重建并比对现有模块，运行库构建测试 |
| 检查类型 | `npm:typecheck:src`、`npm:typecheck` | 前者只检查实现和 Worker，后者还运行各包的消费端类型检查 |
| 运行 npm 包测试 | `npm:test` | 运行声明了 test 的 @crab-dev 包，包含 Wake、CSS、AOT DOM、Lint SDK。需要模块和原生产物 |
| 开发文档 | `docs:dev`、`docs:build`、`docs:check`、`docs:ui:test` | 分别启动预览、生成站点、检查内容与搜索、测试 UI |
| 验证依赖 | `lock:check`、`pnp:conformance:check`、`pnp:components:check` | 分别检查已有 Yarn 锁文件、跨解析器行为、使用本地产物的组件项目 |
| 验证工程脚本 | `scripts:test` | 用 Node 检查运行时来源、V8 归档定位、原生构建性能分析和模块热更新。架构作业在 Cargo 下载依赖前执行 |
| 验证工程约束 | `architecture:check`、`architecture:test` | 前者检查技能和仓库边界，后者通过 Wake CLI 和测试宿主测试检查器，无需 Node API 绑定 |
| 验证发布输入 | `versions:check`、`npm:pack:check`、`release:check` | 分别验证版本、tarball 内容、发布工具与工作流。均不升版或发布 |
| 准备版本 PR | `changeset:version` | 消费 changeset 并写入清单、变更日志、源码版本和两份锁文件，再做不可变安装及校验。只在升版时运行 |

单包的 `test` 和 `typecheck` 可独立执行。Wake 的 `test` 汇总 `test:cli`、`test:addon` 和
`test:federation`，三组互不调用。只验证 Federation 时不需要编译本机绑定。CSS 的 `test` 包含
Wake 运行时和 Node 跨 realm 用例。CI 在已有 Rust CLI 时可直接用它运行对应测试。
分平台的 CI 作业按包选取类型检查，发布前的完整验证只运行一次 `npm:typecheck`，覆盖源码和全部消费端。

专项工具直接调用实现，保留原有参数和运行环境。只校验清单不会启动浏览器。

| 任务 | 命令 |
| --- | --- |
| 浏览器清单 / 校验器测试 | `node scripts/conformance/check-system-browser-conformance.mjs --manifest-only true` / `node scripts/conformance/check-system-browser-conformance.test.mjs` |
| 2k 模块样例 | `node fixtures/2k-modules/verify-project.mjs` |
| Rusty V8 归档准备测试 | `node --test scripts/build/rusty-v8-archive-path.test.mjs` |
| AOT DOM 体积和依赖预算 | `node npm/aot-dom/bench/production.mjs ./target/debug/wake` |
| AOT DOM 预算与共享实例诊断测试 | `node --test npm/aot-dom/bench/production-budget.test.mjs scripts/conformance/check-aot-dom-peers.test.mjs` |
| [AOT DOM 版本与编译产物差分](../npm/aot-dom/test/README.md) | `node scripts/conformance/check-aot-dom-diff.mjs`（Linux，需已构建的 AOT DOM、CLI 和测试宿主） |
| AOT DOM 预编译库发布消费 | `node -r ./.pnp.cjs scripts/conformance/check-aot-dom-consumer.mjs` |
| 性能报告、历史与 PR 评论测试 | `node --test scripts/performance/*.test.mjs` |
| 关键性能对比 | `node scripts/performance/run-performance.mjs --mode key` |
| Lint 迁移报告 | `node scripts/lint/lint-migration-report.mjs <配置文件>` |

### AOT DOM 回归检查

| 变更范围 | 测试入口 | 验收重点 |
| --- | --- | --- |
| 属性与调度 | [运行时矩阵](../npm/aot-dom/test/README.md)和上表的版本差分 | 交叉覆盖测量、属性展开、getter 和 bind。检查读取次数、提交顺序、重入恢复、卸载取消与超时 |
| 编译器 | `cargo test --locked -p wake_compiler --test aot_dom` 和编译产物差分 | 对照固定、动态和混合依赖，验证直接订阅、DOM 写入指令、模板定位及回退路径 |
| 模板、列表与打包 | [工作量基线](../npm/aot-dom/test/README.md#r12-更新成本基线)和生产预算 | 分开统计节点创建、写入、插入、订阅释放和堆占用。显式与 HTML 入口均需通过体积与依赖检查 |

### 测试运行时来源

版本检查和原生包组装共用[来源清单](manifests/test-runtime-sources.json)及 Cargo.lock 解析器。
清单中的每个运行时 crate 只能声明一次，并须匹配锁文件中的包名、版本、crates.io 来源和校验和。
同名其他版本不得代替目标版本。缺失、重复或不一致时两条路径都应失败。

## 开发服务器源码调试

构建 CLI 和 AOT DOM 后，从仓库根运行 `node scripts/conformance/check-devtools.mjs`。
需要 Node 22 或更新版本和支持 Source Map 作用域的 Chrome，可用 `WAKE_CLI`、`CHROME_PATH`
指定本地可执行文件。测试使用独立临时配置，通过 Chrome 自带 DevTools 设置 TSX 断点，
验证单步进入和返回、状态预览、动态导入异常、CPU 采样位置和保存后的断点重绑。
Chrome 更新后如果前端模块路径变化，请先核对脚本中的 DevTools 接口。

## 浏览器构建预览

浏览器构建产品的聚焦入口是 `cargo test --locked --offline -p wake_browser --test project`。
`corepack yarn browser:build` 生成版本匹配的 release WASM 后，设置 `WAKE_BROWSER_WASM_PATH`
为 `npm/wake/dist/browser/wake_browser.wasm` 的绝对路径，运行
`cargo test --locked --offline -p wake_browser --test browser -- --ignored --nocapture --test-threads=1`。
此门禁覆盖真实 Worker/Service Worker、原生与 WASM 产物字节对照、AOT DOM 共享、CSS、图片、延迟分块、
取消与预览释放，并沿用已审查的系统浏览器矩阵。主 npm 包必须包含该 WASM，packed 上限为 4 MiB，
独立 WASM 上限为 10 MiB；平台原生包预算不变。公共声明同时运行 `corepack yarn workspace @crab-dev/wake typecheck` 和
`pnp:conformance:check`。PnP 声明投影覆盖浏览器 SDK 与 Service Worker handler 的类型消费；
仅按精确子路径和目标排除 Worker、独立 Service Worker 与 WASM 三个部署资源入口，其实际文件
由 tarball 审计和真实浏览器消费验证，其他 API 入口仍必须声明 `types`。
浏览器 fixture 的 HTTP 服务必须显式配置已接受连接的阻塞模式，并完整发送大型 WASM 和依赖响应；
默认测试通过强制非阻塞连接及延迟读取验证该传输约束，不依赖 runner 的 socket 继承行为。

## npm 包的 TypeScript 源码

`npm/css`、`npm/aot-dom` 和 `npm/wake` 的实现只改各自的 `src/**/*.ts`。同一模块的
ESM 和 CommonJS 入口共用一个源文件。构建格式见[多入口库构建](../docs/reference/cli/library.mdx)。
三个包在 `wake.library.json` 中配置 `outDir`，构建结果统一放入 `dist/`。CSS 声明随构建生成。
AOT DOM 和 Wake 的手写声明放在各自的 `types/`，其中还包括编译器及原生接口。对外通过包名和公开子路径导入。

首次检出后，从仓库根运行 `corepack yarn install --immutable` 和 `corepack yarn npm:build`，
再运行依赖 npm 包的 Rust 测试、Clippy、文档站或工作区命令。构建脚本先构建 Rust CLI，再依次调用
`wake library build <包目录> --modules`，并同步内嵌的 Federation 运行时。
已有与源码匹配的 CLI 时可用环境变量 `WAKE_CLI` 指向该可执行文件。
只改一个包时可运行 `corepack yarn workspace @crab-dev/css build` 等单包命令。

预编译消费检查将 AOT DOM 与外置 peer 的组件库分别打成 tarball，在临时项目中离线安装。
它核对 NodeNext 声明和实际值导出，加载 ESM 和 CommonJS，最后以生产模式二次打包并通过
本机 Chrome 验证 Context、状态、外部订阅和卸载。可指定 `CHROME_PATH` 或 `WAKE_SYSTEM_BROWSER_PATH`。
检查已有 Node ESM 项目时，运行 `node scripts/conformance/check-aot-dom-peers.mjs <应用目录> <已安装组件库目录>`。
只列出预期共用一棵组件树的入口目录。该命令比较包根、两个 JSX 入口和清单的实际解析地址，
也会指出版本相同但各自安装一份运行库的情况。联邦远程的身份由宿主共享组另行验证。

使用 VS Code 时，用仓库根目录打开工作区。安装依赖后运行一次 `corepack yarn dlx @yarnpkg/sdks@3.3.2 vscode`，
打开 `npm/wake/src/index.ts`，在命令面板执行 `TypeScript: Select TypeScript Version`，
选择 `Use Workspace Version`。这样语言服务才能通过 Yarn PnP 读取 `@types/node`。
源码类型检查直接使用工作区的 TypeScript，引用 Node 类型的包应自行声明 `@types/node` 开发依赖。

Git 忽略三个包的 `dist/`。CI 和发布验证先构建这些模块，再将生成的文件传给依赖它们的作业。
Wake 的本地原生绑定、测试主机和 WASM 也放在 `dist/` 下，分别通过 `native:build` 和 `browser:build` 生成。
本地和发布构建共用 `scripts/build/build-native.mjs`。发布作业单独构建目标测试宿主和 `wake_launcher` 后，通过
`corepack yarn node scripts/build/build-native.mjs --addon-only --target <目标三元组>` 只生成指定目标的绑定。
本地和 PR 的默认配置是 `release`。构建 npm 共享引擎时，通过
`scripts/build/npm-shell.toml` 仅对命令解析与终端显示相关的三个包启用尺寸优化。
独立 Cargo CLI、编译器和应用层保留原配置。npm 正式发布时，五个目标平台都用
`--profile distribution` 构建启动器和共享引擎。暂存时指定同一 profile，
用 `--host` 指向独立构建的测试宿主，Windows 使用 `test-host`，其余平台使用 `release`。
两条路径均向 Cargo 传递 `--locked --offline`。Yarn 4.19 的 PnP 文件句柄尚未实现
`sync()`，仅在该 CLI 进程内用 Node 的 `fsync` 同步同一文件描述符。同步失败必须中断构建。
Windows 构建前会核对同一文件通过路径和句柄读取的设备号与文件编号。两者不一致时，
NAPI 无法确认锁文件归属，构建会在调用 Cargo 前退出。请先检查 Node 版本及工作区文件系统。
这项检查只影响从源码构建原生绑定，已发布包的 Node 支持范围不变。

运行 `corepack yarn npm:build:check` 在临时目录重建比对，
再用 `corepack yarn npm:typecheck` 检查源码和消费端类型。
CLI 测试以 `npm/wake/test` 为发现根，避免把 `.tmp/` 下历史构建的同名测试一起执行。
运行 `corepack yarn native:build` 会把本机启动器、测试宿主和共享引擎写入 `npm/wake/dist`。
源码树的 npm 脚本运行 `dist/native-cli/wake[.exe]`。该程序由 `wake_launcher` 构建，
从启动器目录的上一级加载 `wake.<平台>.node` 的 `wake_cli_main_v1`。
测试使用暂存后的实际路径验证导出在 strip 后仍可调用。单独运行 `cargo build -p wake_cli`
可构建独立 CLI。调试时可指定
`WAKE_CLI_PATH` 和 `WAKE_TEST_HOST_PATH`。`architecture:test` 和 `docs:ui:test` 使用独立 CLI 或本地启动器。
包测试为 Node API 夹具选择本次构建的绑定，覆盖继承的旧绑定路径。无需暂存平台发布包。

Windows x64 的 Rusty V8 预编译归档使用静态 MSVC 运行库。测试宿主及其依赖必须单独以
`+crt-static` 构建。准备好校验过的 `RUSTY_V8_ARCHIVE` 和 Cargo 离线依赖后，可单独构建宿主并
供本地调试的 CLI 使用。以下 PowerShell 示例采用默认 Cargo 输出目录。

```powershell
node scripts/build/build-test-host.mjs --target x86_64-pc-windows-msvc
$env:WAKE_TEST_HOST_PATH = (Resolve-Path target/x86_64-pc-windows-msvc/test-host/wake-test-host.exe).Path
```

本地和 CI 的 `native:build` 自动完成这一步，使用 `CARGO_TARGET_DIR` 时同步调整路径。
Windows 的 `test-host` profile 仅用于宿主。目标运行库参数只传给宿主构建进程，
不得传给独立 CLI、npm 启动器、Node 绑定或整个工作区。链接器警告应使该构建失败。
构建脚本通过 Visual Studio 的 `dumpbin /dependents` 检查宿主 PE 的直接导入表。
若无法读取依赖，或仍导入动态 MSVC、UCRT 运行库，则不进入打包步骤。
其他平台的独立宿主发布构建保持 `release`。运行 `corepack yarn node --test scripts/build/napi-pnp.test.mjs`
检查构建参数、环境隔离及文件暂存。

检查帮助时，根命令应在常用的 80 列终端内显示分组和选项，子命令应解释参数用途。
独立 tarball 消费测试仍走已安装的平台包。Windows 上已加载的 `.node` 文件可能被锁定，
先等构建完成再启动测试，重建前先退出加载该绑定的测试进程。

## 本地临时产物

手工验证的临时脚本、配置和日志放在仓库根 `.tmp/<任务名>/` 下，不散落在 `.tmp` 根目录。
这些文件不提交；任务完成后删除已无用途的一次性脚本和源码备份，只保留仍需复查的证据。
需要长期复用的检查进入正式 `scripts/` 或测试目录，不依赖本地临时路径。

自动化脚本优先使用运行器提供的临时目录，并为每次运行分配独立子目录，在 `finally` 中清理
自己创建的资源。现有性能脚本使用 `RUNNER_TEMP`，缺省回退到根 `.tmp`，并清理本次临时 worktree。
清理前确认路径归属；不按整个 `.tmp` 递归删除其他任务的缓存或产物。`.gitignore` 只忽略根
`/.tmp/`，不隐藏源码或 fixture 内同名路径；已跟踪文件仍接受架构来源检查。

## 1. 本地最小门禁

### 验证范围与结果复用

先从目标所属 crate/package 的清单、现有测试或有效 ADR 的 `Validation` 定位验证入口，再按影响
范围选择本节对应项。下面的命令是按场景选择的入口，不是每个任务都要依次执行的清单。

| 变更范围 | 本地验证要求 |
| --- | --- |
| crate/package 内局部行为或内部重构 | 聚焦测试、所属 crate/package 的测试与静态检查；通过后停止扩大范围 |
| 公共或跨层契约、共享语义、缓存或持久化 | 增加受影响消费者、协议两端和兼容测试；按调用关系确定涉及的 crate/package |
| workspace 依赖或构建配置、广泛影响的共享基础设施 | 运行全 workspace 门禁及对应专项检查 |
| 纯文档、版本或元数据 | 运行对应检查；不因修改了 Markdown 就构建全部产品或运行 Rust 全量测试 |
| 发布、CI 策略变更或用户明确要求全面验证 | 执行相关 CI/发布完整门禁，见第 2、6 节 |

公共 API、动态注册、生成代码、历史格式等影响范围不能仅由静态搜索排除；证据不足或聚焦测试暴露
跨模块问题时，应补查相关入口并扩大验证。领域专项要求仍适用于对应变更，不以节省执行次数省略。

同一相关源码、依赖、配置和工具链下已通过的检查可以复用，记录命令、结果和对应的代码状态；
后续改动只使受影响检查失效。不要仅因结束一轮对话或进入下一阶段再次运行完整门禁。全量检查失败
时先用失败用例定位并修复；聚焦测试通过后，再完成本次要求的全量门禁。缺少依赖或产物时先解决
前置条件，避免原样重试相同失败命令。交付说明实际运行范围、复用证据和剩余风险。

### 1.2 Rust

编译器语法兼容性使用 [独立语法基线](../conformance/syntax/README.md)。运行 `cargo test --locked -p wake_conformance` 和 `cargo syntax check`。

局部修改先复现或运行聚焦测试，再运行所属 crate 门禁；将 `<crate>` 替换为实际包名，影响多个包时
使用多个 `-p`。例如只改 `wake_lint_core` 的内部规则时，选择该 crate 及相应规则测试：

```bash
cargo fmt --all --check
cargo clippy -p <crate> --all-targets -- -D warnings
cargo test -p <crate>
```

workspace 依赖或构建配置、广泛影响的共享基础设施变更，以及要求完整 Rust 验证的 CI/发布阶段，运行：

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Windows x64 上将上面的 `cargo test --workspace` 拆成以下两次运行，分别覆盖普通包和
链接 V8 的四个包。先按上文准备离线依赖和 Rusty V8。示例使用 PowerShell 7，
在干净的子进程中设置目标参数，避免改变后续命令的运行库。单独测试 V8 相关包时
保留第二条命令的 `--target` 和运行库参数，按需缩小 `-p` 范围。

```powershell
cargo test --workspace --exclude wake_ecma_vm --exclude wake_js_runtime --exclude wake_test --exclude wake_test_host --locked --offline
pwsh -NoProfile -Command {
  $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = '-Ctarget-feature=+crt-static -Dlinker-messages'
  cargo test -p wake_ecma_vm -p wake_js_runtime -p wake_test -p wake_test_host --target x86_64-pc-windows-msvc --locked --offline
  exit $LASTEXITCODE
}
```

以上示例假定未设置优先级更高的 `CARGO_ENCODED_RUSTFLAGS` 或 `RUSTFLAGS`。
显式 `--target` 让构建脚本和过程宏继续使用默认运行库。

模块导出/linker 修改还必须覆盖 readable/minified、tree-shaking 开/关、显式导出与 star 的两种源码顺序、
不同 star binding 的歧义、同一最终 binding 的多路径、循环晚声明，以及 CommonJS/external opaque fallback。
结构测试须证明内部 ESM 不再依赖运行时 `Object.keys(namespace)`；retained edit 和 fresh-process
persistent-cache 构建必须与冷构建产生相同 star plan 与产物。

架构或 crate 依赖修改：

```bash
corepack yarn architecture:test
corepack yarn architecture:check
```

Federation contract 或其 crate 边界修改至少先运行：

```bash
cargo test -p wake_federation_contract
cargo clippy -p wake_federation_contract --all-targets -- -D warnings
```

`architecture:check` 同时校验仓库 `.agents/skills` 中 Skill 的 frontmatter、`agents/openai.yaml`
调用配置和本地引用可达性，并执行 [architecture-boundaries.json](architecture-boundaries.json) 的依赖
来源合同：tracked tree 不得包含第三方 source/binary vendor；workspace 外 Rust path dependency、
非 crates.io lock source 或缺失 checksum 会失败；Yarn lock 的外部 locator 必须来自 npm registry、
带 canonical checksum，声明为 conformance source 的少数 npm 包还必须精确 pin。Cargo build 与 npm
lifecycle 下载被禁止，依赖和 Rusty V8 归档只能在独立、校验 checksum 的准备步骤获取。

### 1.3 JavaScript、依赖与包消费

局部 JavaScript 修改先执行对应测试文件及所属 package 的检查；是否需要原生构建取决于选中的测试。
按下表选择额外验证，只有相关输入发生变化或缺少有效结果时才重跑：

| 变更内容 | 额外验证入口 |
| --- | --- |
| 依赖声明、锁文件或 PnP 安装 | `install --immutable --check-cache`、`lock:check`；PnP 解析变化加 `pnp:conformance:check`、`pnp:components:check` |
| 包版本或发布元数据 | `versions:check`、`release:check`；打包内容变化加 `npm:pack:check` |
| Node 绑定或测试 host | `native:build` 与相应 npm 集成测试 |
| 公开 JavaScript API 或类型声明 | 对应包的 `test` 和 `typecheck`，TypeScript 兼容变化加下方 TypeScript 7 检查 |
| 跨包解析、打包或发布消费 | 对应 PnP、tarball 和下述独立 npm 消费门禁 |

下列为跨包安装、解析和发布验证的完整命令集合；局部修改按上表选用，不默认整组运行：

```bash
corepack yarn install --immutable --check-cache
corepack yarn lock:check
corepack yarn npm:build
corepack yarn pnp:conformance:check
corepack yarn versions:check
corepack yarn npm:build:check
corepack yarn native:build
corepack yarn npm:test
corepack yarn npm:typecheck
corepack yarn exec pnpify node scripts/conformance/check-typescript-7.mjs
node scripts/conformance/check-typescript-checker.mjs
corepack yarn npm:pack:check
corepack yarn pnp:components:check
```

[TypeScript 类型诊断矩阵](../conformance/typescript-checker/README.md) 对同一份输入比较本次原生构建和 TypeScript 7.1.2。改动检查器时先检查差异，再决定是否更新基线。

CI 的 Node 作业和 npm 发布前的验证作业都执行 AOT DOM 的运行时测试和 TSX 类型检查。严格 PnP
消费项目须从本地 ZIP 解析 AOT DOM 的根入口和两个 JSX 子入口，Wake 与应用须使用同一份类型。npm tarball 消费检查还覆盖纯静态挂载的 static 子入口。

npm 经典解析或发布消费修改还必须运行聚焦 resolver/watch 测试，并用本轮主包、AOT DOM 包、CSS 包和 matching
平台包 tarball 调用 `scripts/release/check-npm-consumer.mjs`。该脚本强制在源码仓库外创建 npm workspace，
先执行 `npm install --package-lock-only`，确认尚无安装树，再执行 `npm ci --ignore-scripts`，最后验证
CLI、CommonJS/ESM Node API、lint 诊断、build、workspace link、CSS、Wake Test 与 Unix test-host 可执行位；项目任一祖先存在 `.pnp.cjs`
都会失败，防止把 npm 门禁误测成 PnP。

`release:check` 要求每个公共 npm 包声明与发布工作流一致的 Git 仓库 URL
`git+https://github.com/hotlif/wake.git`，避免缺失或错误的 `repository` 使 npm 来源证明
在有序发布中途被拒绝。该检查覆盖新增加的公共包，包括 Lint SDK。

消费验证包含 `@crab-dev/wake/docs` 的 AOT DOM 组件类型。独立项目须显式安装工作区声明的
`@crab-dev/aot-dom`、`@types/node` 和 TypeScript，并保持 `skipLibCheck: false`，避免依赖仓库类型泄漏。

Windows 发布前浏览器检查失败且日志缺少结果时，可手动运行 `Release browser diagnostics`，
填写产生已审计 tarball 的运行 ID 和版本。它在 Windows / Node 26 上复用同一仓库的产物，
保留完整消费检查、浏览器测试退出状态与浏览器版本审查，并在失败时上传 JSON 和截图证据；
该流程不构建或发布包，不能代替正常发布门禁。

JavaScript 测试统一显式导入 `@crab-dev/wake/test`，由 `wake test` 执行；不得新增
`node:test`、Jest/Deno runner 或调用官方 Node/Deno 的产品回退路径。测试 API 采用熟悉的
`describe`/`test`/`expect` 形态，但门禁验证 Wake 自有契约而不是 Jest 兼容性。测试运行时局部修改
选择受影响层的单元、conformance 或集成测试；跨层执行链路变更的完整门禁为：

```bash
cargo test -p wake_ecma_vm -p wake_js_runtime -p wake_test_browser -p wake_test -p wake_test_host
node scripts/conformance/run-test262.mjs
corepack yarn architecture:test
wake test npm/wake/test
```

Windows 按上文运行 V8 四包测试，另行运行 `cargo test -p wake_test_browser`。
Test262 在同样的 PowerShell 子进程内设置目标运行库参数，再设置
`$env:CARGO_BUILD_TARGET = 'x86_64-pc-windows-msvc'` 并运行 `node scripts/conformance/run-test262.mjs`，
使其内部的 `cargo run` 使用显式目标。下文其他 `wake_test` 浏览器测试也使用相同的目标和运行库参数。

需要 Node 宿主语义的用例单独运行。`corepack yarn workspace @crab-dev/wake test:addon` 加载真实
`.node` 绑定，覆盖 Node Worker、socket 与 cleanup-hook 生命周期。`node --test npm/css/test/realm.node.mjs`
验证 Node `vm` 跨 realm 的公开包值语义。这些用例不能由 Wake 自身的测试 realm 证明。
普通 JavaScript 和 CLI 测试仍使用 Wake Test。

`cargo test -p wake_test --test aot_dom_conformance` 使用工作区的 `@crab-dev/aot-dom` 验证
原生 DOM 挂载、实例隔离、交互、包装组件、Hook 和清理。追加 `-- --ignored --nocapture`
在系统 Chromium 中执行同一套断言。

V8/handle、fast DOM、Chromium/CDP、协议并发与 AOT DOM 差分 fixture 分别进入普通单元测试、
固定版本 conformance、真实浏览器 smoke 和 Loom 模型。系统浏览器测试必须记录可执行文件与
CDP 完整版本。`engineering/manifests/system-browser-conformance.json` schema v3 区分当前 experimental
发布证据和 stable readiness：Windows 与 Linux x64 对 reviewed major 151、152、155、156、157 或 158 运行 blocking conformance，Windows x64 另支持已审查的 159；
macOS x64 在托管 runner 滚动切换期间对具备不可变官方清单证据的 reviewed major 150、151、158 或 159、
macOS arm64 对 reviewed major 150、152、157、158 或 159 运行 blocking 功能 smoke，
但证据明确不是 stable
conformance；Linux ARM64 对官方 hosted-runner 无系统 Chromium-family 浏览器的事实生成
machine-readable `unavailable` 证据。major 不匹配直接失败，不下载、不 vendor、也不选择 fallback
浏览器；普通用户仍可运行任意 Wake 可识别的兼容系统浏览器。没有浏览器的普通 Rust 单元测试
不得伪装成 browser gate，stable readiness 也必须保持 `ready: false`，直到五个平台能在同一
exact major 上运行 conformance。

`engineering/manifests/test262-es2024.json` 固定 Test262 官方提交、源码归档 SHA-256 与精确的 ES2024
选择目录。runner 对每个脚本分别执行非严格与严格变体并创建新 V8 realm；选中测试若要求尚未
实现的 module/agent/host 合同会直接失败，禁止以 skip 或更新 expected failure 掩盖。

PnP 门禁通过根工作区精确锁定的 `corepack@0.37.0` 启动 Yarn，避免依赖或覆盖 CI
镜像中的全局 `yarn` shim。Corepack 0.37.0 要求 Node.js `^22.22.2 || ^24.15.0 || >=26.0.0`，
CI 统一使用 Node.js 26，开发时建议使用同一主版本的最新正式版。

Crab 已发布组件的 runtime compatibility/resolver 修改至少运行：

```bash
cargo test -p wake_resolver
cargo test -p wake_bundler
corepack yarn architecture:test
corepack yarn architecture:check
```

### 1.4 Lint

Lint 局部修改按生产者和消费者选择验证入口；只改一条内部规则不要求运行无关的 LSP、SDK 或原生
类型服务门禁。影响共享语义、配置或跨层契约时，增加消费该能力的集成测试：

| 变更内容 | 验证范围 |
| --- | --- |
| 核心规则、诊断或 fix | 对应规则测试与 `wake_lint_core`；影响应用配置、诊断传递或写回时增加 `wake_app` 对应 lint 测试 |
| 原生 TypeScript 查询或 host 选择 | 对应类型服务测试（含 `--ignored`）、host 选择脚本测试与消费查询的规则测试 |
| LSP 或编辑器 | `wake_lint_lsp`、下方 LSP 冒烟与清单检查。完整扩展检查运行 `corepack yarn workspace wake-lint check` |
| 扩展 SDK 或迁移报告 | 对应 SDK 测试或下方迁移报告测试，契约变化补消费端测试 |
| 文件发现、项目根、模块图或 PnP | 对应 `wake_app` lint 集成测试与下方真实项目冒烟测试 |
| 性能敏感的规则执行路径 | 对应行为回归及 `wake_lint_core` benchmark 编译；性能结论按第 5 节测量 |

下列为 Lint 跨层产品验收的完整入口集合，发布或变更覆盖整个产品链路时运行；局部修改按上表选用。

在运行被 `--ignored` 标记的原生类型服务测试前，执行 `node scripts/lint/find-native-typescript.mjs
--github-env`，由仓库 PnP 安装选择当前 runner 的 `@typescript/typescript-*` 原生编译器并设置
`WAKE_LINT_TYPESCRIPT_EXE`。

```bash
cargo test -p wake_lint_core
cargo test -p wake_app --test lint
cargo test -p wake_app --lib lint::type_service -- --ignored
cargo test -p wake_lint_lsp
node --test scripts/lint/lint-migration-report.test.mjs
corepack yarn workspace @crab-dev/wake-lint-sdk test
node --test scripts/lint/find-native-typescript.test.mjs
# after building target/debug/wake; covers JS/MJS/CJS/JSX/TS/MTS/CTS/TSX/Markdown, module rules, and npm/package/workspace/PnP project-root plus repository AOT DOM/Docs/PnP fixtures
corepack yarn --cwd fixtures/aot-dom-ts-app-yarn-pnp install --immutable
node scripts/lint/lint-real-project-smoke.mjs
node editors/vscode-lint/scripts/check-manifest.mjs
cargo bench -p wake_lint_core --bench lint --no-run --locked --offline
# after building wake-lint-language-server in target/debug
node scripts/lint/lint-lsp-smoke.mjs
```

涉及 Crab 组件解析或模块请求身份的修改，测试必须同时覆盖 parser-owned `Import`、`ExportFrom`、
`Require` 和不映射的 `DynamicImport`；
loader 输入字节及字符串、模板、注释、正则诱饵；应用、其他第三方、组件内部/嵌套入口和伪 manifest
负例；classic/workspace/virtual/unplugged/zip manifest identity；source alias 隔离；PnP declared 与
`PnpDependency::Undeclared`；以及 readable/minified Node 执行和 cold/retained/persistent-warm 逐字节
等价。仅检查 bundle 中的包名字符串不能代替运行时与结构化 request identity 证据。

### 1.5 文档

只修改 `AGENTS.md`、`engineering/`、README 或 Skill 说明时，运行 `corepack yarn docs:check`；
修改 `.agents/skills` 时还运行 `node scripts/architecture/check-skills.mjs` 并按[项目技能的验收](#项目技能的验收)复核。纯文字与链接
变更不要求 `docs:build` 或 `cargo test -p wake_docs`。

修改产品站点 `docs/` 的 MDX、导航、Demo、主题或其他实际构建输入时，增加 `corepack yarn docs:build`。
修改 `wake_docs` 编译器、路由或运行时时，增加对应聚焦测试和所属 crate/package 门禁；完整 Docs 链路
变更或发布验收使用：

```bash
corepack yarn docs:check
corepack yarn docs:build
cargo test -p wake_docs
```

`docs:check` 校验 Frontmatter、canonical encoded route、站内路由和仓库文档链接，并执行 runtime route
codec/search 测试；checker 与浏览器必须直接共享 `runtime/routes.mjs`，不能复制 slug 规则。`docs:build`
验证 MDX 和 AOT DOM 的实际打包结果。

ADR 0071 的 Docs Demo 视觉回归在 CI `browser-conformance` 的 Linux x64 目标上运行：先确认受审系统
Chrome 的 CDP 身份，再构建当前 `wake_test_host` 与 CLI，显式执行
`cargo test -p wake_cli --test docs_test docs_demo_matrix_uses_real_css_preview_and_reviewed_baselines -- --ignored --exact --nocapture --test-threads=1`。
该用例在临时项目中验证四组合的缺失基线、显式创建、重跑匹配、CSS 差异及渲染和网络失败；它不代替
产品站点的已审核截图基线。用例失败时保留临时项目，CI 上传截图、差异页与各阶段 JSON/错误输出。
产品站点应将其基线随 Demo 源码提交，日常 CI 使用不带
`--update-snapshots` 的 `wake docs test` 比较。

#### 项目技能的验收

`AGENTS.md` 负责通用工作约定。每个 Skill 用自己的 `description` 描述适用任务，正文给出领域判断和
可复核的证据入口。`check-skills.mjs` 发现所有技能，检查非空正文、元数据和引用，并确保
[ADR 0044](decisions/0044-architecture-decision-routing.md) 要求的架构入口存在且支持自动调用。
架构测试同时检查仓库提供的领域入口。技能可独立使用，无需携带专属的评估协议。

改变技能的职责或触发条件时，从下表选受影响的任务和一个容易误判的邻近任务复核。
只给评估者任务和必要的原始材料，用实际定位、证据和结论判断。自动选择需宿主记录才能确认；
手动指定技能只验证指导内容。涉及写入的试验使用独立可丢弃的副本。

| 示例任务 | 预期入口 | 能区分对错的证据 |
| --- | --- | --- |
| 修正 README 错字或抽取私有函数 | 通用约定 | 前者检查文档，后者先建立测试基线 |
| 复核跨进程提交改为并行写入的风险 | `architect-wake` | 指明谁能提交、失败后读者见到哪个版本，以及如何证伪 |
| 判断一项提案能否约束当前依赖 | `architect-wake` | 核对决策状态和机器规则，区分提案与已采纳约束 |
| 检查跨层 DTO 字段能否删除 | `architect-wake` | 搜索零命中时核对生成代码、注册入口、旧格式和外部使用风险 |
| 单文件转译后 emoji 后面的列号偏移 | `compiler-wake` | 比较 UTF-16 列和字节位置，检查开关映射时的代码 |
| 只有二次构建保留已删除的动态依赖 | `bundler-wake` | 同一终态比较冷构建、会话复用和持久化恢复 |
| 重排带 key 的行后，编辑框状态落到另一行 | `aot-dom-wake` | 跟踪节点、组件状态和销毁回调的身份 |
| 评估列表重排优化的耗时和首屏体积能否领先 React | `aot-dom-wake`、`performance-wake` | 同等功能下分开验证行身份、交错计时和生产体积，标出未测项 |

### 1.6 Crab CSS 编辑器

Crab CSS 编辑器修改：

```bash
corepack yarn install --immutable --check-cache
HOST_TARGET=x86_64-unknown-linux-gnu # 替换为本机受支持的 Rust target
cargo fetch --locked
node scripts/build/prepare-rusty-v8.mjs --target "$HOST_TARGET"
# 本地按归档 SHA-256 隔离同名版本。将上一步打印的已校验路径传入正式离线构建。
RUSTY_V8_ARCHIVE=/absolute/path/to/verified/archive \
  cargo build --release -p wake_test_host -p wake_cli --locked --offline
WAKE_BIN="$PWD/target/release/wake" corepack yarn workspace crab-css check
cargo test -p wake_css_language -p wake_css_lsp --locked --offline
```

Windows 按上文单独构建 MSVC 测试宿主，再用 `cargo build --release -p wake_cli --locked --offline`
构建独立 CLI。把两次构建的 `wake-test-host.exe` 与 `wake.exe` 放到同一个临时目录，
将 `WAKE_BIN` 指向其中的 `wake.exe`。Manifest 测试只由显式
`WAKE_BIN` 启动本轮 CLI，并解析同目录的 `wake-test-host[.exe]`；不得加载 optional `.node`、从
`node_modules` staging host，或调用 Cargo/下载 fallback。
VSIX `verify` 因末尾执行 all-target `architecture:check`，必须先 `cargo fetch --locked` 获取完整
lock graph；Extension Host 与五个平台打包 job 只 target-scoped fetch 自己的 Rust target，但随后
正式 `cargo build` 一律使用 `--locked --offline`。这些 CLI-only job 不准备或链接 V8。

本平台先构建 `wake_css_lsp` release 二进制，再用 `editors/vscode-css` 的 `package:vsix`
脚本生成 VSIX。脚本会检查归档只包含一个目标二进制、无开发目录且不超过 15 MiB。
Manifest 与语言服务测试还必须验证自定义 semantic token 的名称、legend 索引和 CSS TextMate
scope 回退一致，避免嵌入式 CSS 值重新继承宿主 TypeScript 的 `keyword` 主题规则。补全测试必须
在真实 Extension Host 中键入属性前缀、接受自动弹出的候选并断言编辑结果，同时验证模板外位置
返回不适用；不能只覆盖等同于 `Ctrl+Space` 的显式请求。

## 2. CI 矩阵

### 按改动选择检查

PR 使用 GitHub 测试合并提交与第一父提交之间的完整差异。重命名同时检查原路径和新路径，多类改动取并集。
文档说明只校验内容，站点输入增加生产构建。Rust 源码按 Cargo 工作区反向依赖选择测试包，
Windows 独立运行 V8 目标。Yarn 包按工作区依赖和跨语言集成关系选择构建、类型、消费和浏览器检查。
公共构建配置、未知输入、空差异、依赖分析失败和标题含 `[full ci]` 的 PR 恢复完整检查。
普通 PR 按依赖选择 Miri、Loom 和 Test262。定时任务和手动 CI 跑全量。canary 继续执行发布所需的完整主 CI。发布工作流调用的 macOS 专项不裁剪。

在本地用 `node scripts/ci/plan.mjs --paths README.md` 查看计划，或用 `--diff BASE HEAD` 对比两棵提交树。
用 `node --test scripts/ci/*.test.mjs` 验证分类、依赖闭包、产物前置条件和全量回退。
使用已登录的 GitHub CLI 和 Node 26 运行 `node scripts/ci/timings.mjs RUN_ID ...`，对比相似改动。
输出最近一次尝试的实际耗时、各任务耗时之和、首个任务启动延迟及最后结束的任务。各任务耗时之和不代表计费分钟。
工作流摘要列出选择原因和执行范围。新增目录默认执行完整检查，确认依赖和验证入口后再加入分类。

| PR 改动示例 | 检查范围 |
| --- | --- |
| 根 README | 文档内容校验，无需安装依赖 |
| Docs 页面 | JS 构建、链接和生产站点 |
| AOT DOM 行为测试 | Linux 上执行 DOM 和 CSS 测试、类型检查 |
| AOT DOM 或 CSS 的 src | 增加打包、体积、浏览器、打包器集成和下游验证。公共声明变更还会验证原生消费包 |
| Rust 集成测试 | 对应包的测试、格式、Clippy 和架构检查。仅改 CSS、CSS 语言、ECMA AST 或解析器的可移植测试时只跑 Linux |
| 锁文件、CI 配置 | 完整常规 PR 矩阵 |

`.github/workflows/ci.yml` 当前包含：

| Job | 平台/工具链 | 目的 |
| --- | --- | --- |
| `architecture` | Ubuntu / Rust 1.100.1 + Node 26 | 验证工程脚本，再用本轮 CLI 和测试宿主验证架构、Docs UI、组件运行时和发布覆盖 |
| `fmt` | Ubuntu / Rust 1.100.1 | rustfmt 无差异 |
| `clippy` | Ubuntu / Rust 1.100.1 | workspace 全 target，warnings 视为错误 |
| `test` | Ubuntu、Windows / Rust 1.100.1 + Node 26 | 按影响范围或全 workspace 测试。Windows 将四个 V8 相关包和其余包分开并行执行，保留调试断言，省去 PDB 生成 |
| `lint-product` | Ubuntu、Windows，完整 CI 加 macOS / Rust 1.100.1 + Node 26 | Wake 原生 lint 核心/应用/LSP、真实多语言项目、协议 smoke、迁移与独立 SDK 门禁 |
| `test262-es2024` | Ubuntu / Rust 1.100.1 + Node 26 | checksum 固定的 Test262 ES2024 选择集 |
| `browser-conformance` | Windows、Linux / Rust 1.100.1 + Node 26 | Windows 与 Linux x64 reviewed major 151/152/155/156/157/158 conformance（Windows 另含 159）、Linux ARM64 reviewed unavailable 证据 |
| `macos-smoke` | 涉及浏览器的普通 PR、canary 推送 / macOS Intel | 启动镜像预装的 Chrome for Testing，校验真实浏览器身份和版本，运行 CDP 测试并上传证据 |
| `macos-browser` | 完整 CI / macOS x64、arm64 | 两种架构均执行浏览器身份、CDP、Worker WASM、AOT DOM、截图、Federation 和覆盖率检查 |
| `browser-conformance` 的 Linux x64 步骤 | Ubuntu / Node 26 | 验证五平台共享 exact-major readiness 仍明确 blocked，避免把 experimental 证据误标为 stable |
| `typescript-7` | Ubuntu、Windows / Node 26 + TypeScript 7 | TS7 CLI 版本、严格类型与 TS/TSX 兼容 fixture |
| `miri` | Ubuntu / nightly | `wake_ecma_ast` 和 `wake_dataflow_engine` 手写 unsafe/内存模型 |
| `loom` | Ubuntu / Rust 1.100.1 | single-flight 线程交错 |
| `bench-smoke` | Ubuntu / Rust 1.100.1 + Node 26 | 验证确定性 Northstar 2k 语料与 committed oracle、增量工作量门禁，并编译全部 benchmark |
| `css` | Ubuntu / Rust 1.100.1 + Node 26 | 用本轮构建的 Wake CLI/host 跑 CSS runtime，并单独跑 Node realm 门禁 |
| `browser-compiler` | Ubuntu / Rust 1.100.1 + Node 26 | 与 Yarn PnP 并行构建并验证一份 WASM，供本次打包和各平台浏览器测试使用 |
| `npm-package-artifacts` | Windows、Linux x64 / Node 26 | 构建共享引擎、测试宿主和启动器。Windows 复用本轮产物运行 API、类型、启动和 PnP Components 检查，两个平台均打包两种发行包并记录所测 Git 版本 |
| `npm-consumer` | Windows、Linux x64 / Node 26 | 在仓库外验证两种发行包的默认安装、平台选择和原生启动，再验证 npm lock、全新 `npm ci` 与经典解析 |
| `docs` | Ubuntu / Node 26 | 文档链接检查和生产构建 |
| `vscode-css` | Windows、macOS x64/arm64、manylinux glibc 2.28 x64/arm64 | PR 与 canary 并行验证语言核心和 Extension Host。主 CI 覆盖的架构和发布检查只执行一次。扩展标签和手动运行另做五平台 VSIX 打包与归档检查 |

普通 PR 和 `canary` 推送的 macOS 任务仅在 Intel 上跑浏览器驱动冒烟测试，无需构建内嵌 V8、下载 JS 或 WASM 产物。
每周六 02:23 UTC 运行完整 CI，包含双架构 macOS 浏览器测试及 ARM64 原生 lint。
需要在合并前验证完整矩阵时，在创建 PR 或推送新提交前将 `[full ci]` 加入标题。此时完整检查替代 Intel 冒烟，PR 仍只读缓存。
只有通过日常 CI 的 `canary` 推送能启动自动发布准备。更新版本 PR 时不调度 macOS 完整验证，定时检查不触发发布。

同一 PR 更新后，CI、Syntax conformance、Performance 和 VS Code 分别取消自己的过期运行。canary 推送、标签、定时和手动运行互不取消。
Node 包声明的 `>=22.14 <27` 保持不变。Actions 只验证当前稳定主版本 26，不再自动验证 22.14 和 24。
`npm-package-artifacts` 用 `native:build --ci` 在同一 Cargo 调用中构建共享引擎和启动器。
Linux 同时构建测试宿主，Windows 单独构建静态运行库的测试宿主。
CI 的 `release` 构建关闭跨 crate LTO。Windows 和 Linux 的原生打包任务都使用 `opt-level="s"` 和单代码生成单元。
单改 TypeScript checker 脚本或基线时只在 Linux 验证原生绑定。打包和消费共用平台矩阵，直接使用通过检查的 tarball。
两个平台均使用本轮暂存的启动器，禁止通过 `WAKE_CLI_PATH` 绕开测试。
发布流程独立构建并审计正式包。打包检查在消费验证时输出所需归档，正式发布时输出所有指定归档，本地默认只做 dry-run。共享引擎和启动器使用 Fat LTO、`opt-level=3` 和单代码生成单元，
Windows 测试宿主使用 `test-host`，继承发行配置并设置 `opt-level="s"`。其他平台的
测试宿主使用 Thin LTO。WASM 和性能基准仍使用原有 profile。
原生打包和浏览器任务与 JS、WASM 构建同时进入队列。前者先构建原生文件，后者先验证系统浏览器和 CDP。
Rust 测试与原生 lint 也同时进入队列，先准备工具链和 Cargo 依赖，lint 还会预先构建 CLI 和语言服务器。
下载前按本次运行和尝试编号确认所需上游成功。原生打包与浏览器任务需要 JS 和 WASM，Rust 测试和 lint 只需要 JS。
上游失败或等待超过 15 分钟时任务失败。
Linux x64 同时生成 Linux ARM64 不可用记录和五平台 stable readiness 报告，保留独立的证据文件。
浏览器 CI 单独编译 `wake_browser`，防止 `wake_test` 的依赖特性改变原生与 WASM 的构建标识。Intel macOS 省去调试符号。
CI 和 Performance 只在 canary 写入 Rust 依赖缓存。PR 读取基线缓存，避免在每个 PR 的合并引用下重复保存。
缓存未命中时仍按锁文件构建。不同平台、工具链和编译配置保留各自的缓存键。

- Linux 的 architecture 写入 `ci-linux-host`，CSS 和 Test262 只读。docs 直接下载本轮 Yarn PnP 构建的 CLI 和 JS 库。
- Windows 的 V8 相关包与其余 workspace 测试使用不同的运行库和依赖特性，分别保存缓存。
- macOS 冒烟测试读取 Intel 浏览器任务的缓存。VS Code 验证和扩展测试读取 Linux bench-smoke 的 release 依赖。
- Performance 的 PR 分片读取相同工具链的完整基准缓存，与 CI 的 bench-smoke 分开。

Yarn PnP 和并行安装依赖的任务使用 `yarn install --immutable --check-cache`。依赖 Yarn PnP 成功的任务
使用 `yarn install --immutable`，避免重复下载校验。内嵌 V8 的任务通过 `cargo fetch --locked`
准备依赖，再单独校验目标 Rusty V8 archive。随后的 Cargo test、clippy、bench 和 build
使用 `--locked --offline`，不会在正式构建阶段联网或从仓库 vendor 第三方源码。
architecture job 的 all-target Cargo tree 与所有随后执行 NAPI CLI build 的 job 必须先 fetch 完整
lock graph，不能使用 target-scoped fetch；Rusty V8 archive 校验仍必须保持 target-specific。NAPI
结束后以 `git diff --exit-code -- Cargo.lock` 证明 offline metadata/build 没有改写锁文件。

## 3. 回归矩阵

### 3.1 编译器

- lexer snapshot：字面量、模板、正则、ASI、类私有名和 JSX 边界；
- parser/semantic：JS、TS、JSX、TSX、scope、引用、依赖与顶层 await；
- TypeScript 7 compatibility fixture：高级类型、类/函数、模块、TSX、值语义及严格类型负例；
- typed IR 所有权：`typed_ir.rs` 的测试必须覆盖全部 parser/lowering 节点进入 owned arena、稳定
  `NodeId`/`ListId`/`NameId`/`SymbolId`、source/derived/synthetic origin、结构 mutation、tombstone、clone、
  fingerprint 和 `validate()` 反例。每个代表性 JS/TS/JSX/TSX 程序必须经过 lower→typed emit→reparse；
  搜索门禁还要证明生产 codegen 只读取最终 owned typed IR，不读取 parser AST、外部优化计划或兼容 emitter；
- 结构化编辑：`typed_edits.rs` 覆盖 primitive/expression define、CSS-in-JS replacement、statement/binding
  删除、依赖保留、shorthand 展开、写目标保护，以及目标不唯一、重叠、owner 错配和错误节点类别诊断。
  输入字符串不能成为 codegen rewrite 事实；
- 当前树分析：`typed_analysis.rs` 覆盖 lexical scope、遮蔽、closure capture、读写、direct eval/with 的
  局部冻结、CFG edge、确定初始化、TDZ、effect 和 escape summary。相同 program revision 必须复用当前
  analysis；结构改写后必须在下一次 binding-sensitive pass 前重新 `TypedAnalysis::rebuild`，并证明已删除/
  替换引用、控制流和别名不会通过旧分析继续计活。work-count 必须同时覆盖“无变化仅一次”和“变化后重建”；
- 固定点 pass：`typed_pipeline.rs`、`typed_passes.rs` 与 `typed_inline.rs` 覆盖固定顺序、统一真实变更计数、
  二次机会、无变更终止和 100 轮诊断，以及 primitive fold、条件简化、封闭函数内联、单次变量内联、
  DCE、声明/sequence 合并和 late peephole 的正反例。候选成本测试必须包含 precedence parentheses、token
  separator、重复引用、改名后长度和极端保留名，所有依赖体积收益的候选只允许不增长；
- minify 语义：覆盖闭包/遮蔽、eval/with、TDZ、try/finally、labels、switch/loops、类与装饰器、using、
  BigInt、NaN/-0、optional chain、默认参数、解构、await/yield、`this`/`arguments`/`super`/`new.target`、
  初始化器及异常/副作用顺序。无法证明的语法要局部保持原形，不允许整模块 fallback；
- 属性与名字安全：`typed_mangle.rs` 覆盖类私有名和封闭局部对象正例，以及动态访问、逃逸、枚举、反射、
  序列化、Proxy、delete、spread/rest、方法/accessor、公共/宿主/协议属性的保守反例；另覆盖 capture、
  作用域槽复用、运行时可观察函数/类名、保留名和重复运行确定性；
- typed codegen/Source Map：`wake_ecma_codegen/src/typed.rs` 覆盖全部 typed node、优先级/token 边界、最短
  字面量和输出重解析。Mapped/unmapped 必须执行相同 token walk 并产生逐字节相同 body；Source、Derived、
  TrustedEdit、Synthetic/unmapped 和改名 V3 `names` 分别测试 generated/source 位置。折叠、函数体内联、
  实参替换、CSS 编辑和模块 wrapper 的细粒度映射不能互相代替证据；
- typed modules：`typed_modules.rs` 覆盖 plan→seal→finalize、显式 `None` 与 `Some(empty)` liveness、非法
  `(ModuleId, SymbolId)` 内部根、声明保留名与公开观察名的分离、同一绑定多 public alias、具名/default/
  namespace re-export 的 getter 过滤及源副作用保留、稳定名称到当前符号的别名/遮蔽解析、
  Preserve ESM、Preserve CJS、bundled CJS、import/export/re-export、default/
  namespace interop、receiver stripping、循环和顶层 await。最终 emit 前必须验证没有 pending sentinel；
- concat 所有权证据：`wake_bundler::concat` 的私有表驱动用例覆盖安全 ESM、顶层/嵌套 `var`、嵌套
  `this` 与无 ESM syntax 的保守结果；codegen 不再导出 `ConcatBlockInfo`/扫描入口；
- fuzz smoke：随机输入不 panic；深度 fuzz 使用 `cargo +nightly fuzz run lex` 人工执行。

上述矩阵只有在对应命令实际通过后才能写成已验证能力；单点字符串断言、origin 元数据存在或单个
mapped fixture 都不能替代运行时差分、重解析和完整 source-map 坐标断言。

### 3.2 增量与缓存

- 同内容二次构建应命中；
- 单文件变化只失效受影响记录；
- resolver miss、结构性文件和配置身份正确失效；
- persistent cache 冷/热路径覆盖生成体、保留模块 ID、Source Map/names、concat、顶层 await 和代码分割；
- 压缩器版本（当前 `wake-closure-minifier-v13`）、defines/drop flags、图/缓存中的声明保留名、公开观察名、
  star 事实、可信编辑和保留名变化必须正确失效。当前 AST 的 `SymbolId` 只用于 optimizer 内部，不是指纹或持久
  缓存输入；
  retained edges 使用不含最终 chunk 编号的 optimizer key；JavaScript body、mapping facts 和 generated
  discarded-request ranges 使用 retained 收敛后的 final-layout key 并在持久层存取。`want_map` 不进入
  optimize/body identity；
  同实例开 map、未映射冷缓存后新进程开 map、shared rebucket 均有回归；
- 同一线程配置下重复 optimize 的名字、指纹和 pass 统计已有确定性用例；bundler 另有 1/4 worker
  的代码、分包 map 和 assets 对拍。更多调度配置以及优化器保留依赖/pass 统计的跨线程对拍仍需扩展；
- `wake_dataflow_engine` 红绿参考、并发压力、循环检测和纯并行降级通过。

#### 3.2.1 BuildSession 所有权门禁

- typed `BuildOptions` 必须覆盖 JSX、entry/chunk 命名、单 chunk hash、persistent cache 和完整
  bundler-facing Federation plan；每个新增语义选项都要有从 session 到产物或缓存身份的回归；
- one-shot 与 retained 首次构建必须比较完整 `BuildOutput`：bundle、module/update/cache counts、全部
  diagnostic 字段、entry index、chunk 的 code/kind/id/imports/dynamic imports/styles/source map，以及
  asset bytes/CSS flag/owner metadata；不能只比较入口字符串；
- consuming `build_once(self, request)` 用 compile-fail 证明不能调用第二次，并验证 one-shot 不启用
  retained load cache、不提交输出；retained 则覆盖 generation、强制构建和 current-output 的原子 commit；
- `scripts/architecture/check-architecture.test.mjs` 扫描 `crates/` 下全部 Rust 产品、integration、example 与 benchmark
  源码，仅豁免 `crates/wake_bundler/src/` 内部实现/unit test；边界外不得引用底层 engine 类型或
  `BuildSession::from_incremental`。长期契约见
  [ADR 0027](decisions/0027-build-session-ownership-and-lifetime.md)。

#### 3.2.2 BuildGeneration 候选一致性门禁

- generation filesystem 用可变/计数 fake filesystem 覆盖七个 method family、success/failure replay、
  精确路径拼写、跨 retained/one-shot view 共享、并发 first-query single-flight 和 advance 后重新观察；
- 必须单独证明明确的非保证：同一 generation 中未观察路径可以看到底层后续变化，且先观察
  `exists` 不会冻结首次 `read`。测试与文档不得把 lazy query cache 称为事务或全局 filesystem snapshot；
- application one-shot 与 retained build context 都要证明 container/shared one-shot children 来自同一个
  `BuildGeneration` epoch；watcher batch 必须在 retained invalidation/build 之前 advance；
- Federation 类型 emitter 每个候选只允许一次 source observation。最终 `buildId` 只作为
  `FrozenDeclarationGraph` 纯 binder 的输入并得到 types/ambient files，identity 阶段与物化阶段不得二次
  读取声明源；冻结与绑定契约见 [ADR 0040](decisions/0040-parser-owned-frozen-declaration-graph.md)；
- fault injection 分别覆盖 application、container、shared provider、types、manifest/bootstrap、HTML、
  hidden map 与 staging commit。任一步失败均不得改变 last-good public tree、returned inventory 或 runtime
  snapshot，成功候选只跨一次 publication boundary；
- dev Federation fixture 必须证明 synthetic container、application、exposes 与 shared fallback 共用一个
  retained session/combined graph，失败 rebuild 不安装部分 snapshot；
- `scripts/architecture/check-architecture.test.mjs` 只扫描 `wake_app` federation 的生产区段，拒绝直接
  `BuildSession::new*` 与 `Arc::new(OsFileSystem)`，同时要求公开 `BuildGeneration` owner、build-context
  retained pair 和至少两个 generation-owned transient builds。`#[cfg(test)] mod tests` 内的隔离 fixture
  明确允许直接构造。长期契约见
  [ADR 0028](decisions/0028-build-generation-ownership-and-observation-cache.md)。

#### 3.2.3 精确文件发布门禁

- `wake_app::output` 的故障注入必须在第二个 install 前失败并证明已安装文件、全部旧目标及外部
  sentinel 字节恢复；Windows 另以拒绝 delete sharing 的锁定第二目标覆盖真实 OS 失败；
- 输出身份矩阵覆盖词法同一路径、大小写语义、canonical/symlink/reparse、hard link、缺失目标的
  canonical parent 投影，以及输入在提交前消失时 fail-closed；成功后不得遗留正常 stage/backup 文件；
- bundle 覆盖 `entry == outfile`、传递模块碰撞、map 候选碰撞、成功 code+map 替换、锁定 map 回滚和
  `sourceMap: false` 保留无 ownership 证据的相邻旧 map；返回 inventory 只列本轮实际安装文件；
- token 的记录型 `ResolutionEnvironment` 必须覆盖根/递归 token 配置及 PnP manifest/archive 读取；
  Docgen 必须由 `wake_tsdoc` 返回递归类型读取 provenance，不得在产品层猜测固定文件列表；
- `scripts/architecture/check-architecture.test.mjs` 固定统一 publisher、记录型 filesystem、Docgen provenance API、
  bundle 单次候选提交，并拒绝 token/Docgen 恢复直接 `atomic_write`。长期契约见
  [ADR 0036](decisions/0036-input-disjoint-exact-output-transactions.md)。
- Node 公共契约必须静态比较 Rust `OutputFileKind`、TypeScript union，以及 Rust/浏览器/声明三方
  Federation error code 集合；`federationUpdated` 和未知 native event 都要有 adapter 行为测试。
- 发布验证必须 pack `npm/wake`，在 PnP 树外从本地 tarball 安装，并以 NodeNext、
  `skipLibCheck: false` 验证 Federation 两个 ESM 子路径。见
  [ADR 0029](decisions/0029-node-contract-and-federation-control-ownership.md)。
- PnP 文件系统必须以同一长生命周期环境覆盖 zip v1 读取、物理 archive 覆写、watcher path 失效与
  v2 重读；另以两个 archive 证明精确失效不驱逐无关缓存，并用受控并发证明 in-flight v1 open 不能
  在失效后回填。virtual zip `read_dir` 的返回值必须保持逻辑路径身份。见
  [ADR 0022](decisions/0022-yarn-pnp-ownership.md)。

### 3.3 Bundler fixture

`fixtures/` 覆盖：

- `hello-esm`：最小 ESM；
- `aot-dom-ts-app`：AOT DOM + TypeScript；
- `aot-dom-ts-app-yarn-pnp`：Yarn PnP/zip 包；
- `monaco-worker-yarn-pnp`：真实 Monaco 静态 Worker URL 位于项目根外 Yarn 缓存的构建与资源发布回归；在该目录运行 `yarn reproduce`；
- `aot-dom-components-yarn-pnp`：只声明 Wake 和 AOT DOM 的 Components PnP 发布包门禁；
- `aot-dom-docs`：MDX、Demo、Props、主题和组件工作台；
- `aot-dom-docs-workspaces`：一个主站与两个隔离工作台的聚合生产构建；
- `2k-modules`：确定性 Northstar 商务控制台，验证 2000 个应用模块全部可达、生成摘要和精确运行时 oracle，再对比 Wake、Vite 与 webpack 的无缓存生产构建。

关键语义必须执行产物或在真实服务器中验证。仅检查 bundle 字符串适合局部形态断言，不能替代运行时回归。
`browser-conformance` CI 的 Linux x64 目标在确认受审系统 Chrome 身份后，显式执行
`cargo test --locked --offline -p wake_test --test app_browser_conformance -- --ignored --nocapture --test-threads=1`。
该浏览器证据使用工作区的 `@crab-dev/aot-dom` 和编译后的 JSX，覆盖一次 Live Reload 与状态重置、
根路径及子路径的资源、导航和 404。连续 512 次同步点击必须合并成一次文本写入，并保留原有节点与
挂载实例；重复卸载必须只清理一次，且丢弃待提交的更新。
其中 `component_scan` 用例无需 UI 包或 Yarn fixture，覆盖开发与生产中仅读取扫描元数据不加载页面、
按调用加载页面及独占 JS/CSS、重复调用不重复执行、`generate_source` 开关及元数据保持，
并验证开发模式修改 frontmatter、新增和删除页面后的 Live Reload；可按 `component_scan` 过滤执行。
失败时上传 `target/browser-artifacts/app-conformance/` 下的截图、控制台/网络记录及页面状态。
同一 Linux x64 浏览器目标还显式执行
`cargo test --locked --offline -p wake_test --test components_browser_conformance -- --ignored --nocapture --test-threads=1`。
它在独立 Components 工作台验证类型生成的 Controls、默认值、字符串编辑后 iframe/URL 同步、显式 unset、
重置、hash 深链和刷新恢复、视口选择，以及 Demo 抛错诊断后通过 Controls 编辑恢复；失败时上传
`target/browser-artifacts/components-conformance/` 中的截图、控制台/网络记录和页面状态，并保留 fixture。
生产 Docs 静态路由由同一目标显式执行
`cargo test --locked --offline -p wake_test --test static_docs_browser_conformance -- --ignored --nocapture --test-threads=1`：
以 `fixtures/aot-dom-docs` 构建 `/handbook/` 站点，在目录 index 与生成的 404 shell 静态托管下检查首页、
站内导航、深层页面直达和刷新、Demo iframe 与脚本/样式的 base 前缀、public SVG 和缺失资源的 404。
同一测试入口还在该生产站点的独立 Demo 中点击按钮并确认 iframe 内容与父页面高度同步变化；切换移动视口、
展开源码和明暗主题时检查文档 URL、Demo 内部状态及父子 frame 的主题状态。
失败时上传 `target/browser-artifacts/static-docs-conformance/` 的截图、控制台/网络记录、页面状态及保留的 fixture。
当前浏览器矩阵尚未覆盖更多 Docs 页面、搜索、窄屏导航及其他受审浏览器平台的目标 runner 结果。
`wake_ecma_codegen/tests/typed_pipeline_acceptance.rs` 是 owned optimizer 的统一差分 harness：完全自有的
JS/TS/JSX/TSX 案例逐例生成 readable/minified/mapped body，重新解析两份 JavaScript，并在 Node VM 中
比较返回值、异常类型和日志顺序；mapped/unmapped body 必须逐字节相同。Bundler 的 runtime differential
matrix 再覆盖控制流、参数/解构、async/generator、装饰器，以及 ESM/CJS 循环、live export、动态 chunk
和顶层 await 的最终 bundle 语义。语料不得复制 Closure Compiler 或其他第三方压缩器的测试、源码或语料。
Library CommonJS 回归必须由 Node 加载最终入口和内部 preserve-module 文件；Windows 重复构建测试
必须覆盖被 watcher 持有的输出目录、变化声明替换和中途失败回滚。Preserve-CJS 运行时用例还必须
比较初值/变更后的实时命名导入和 re-export、循环、default interop、命名 import call/tag receiver、namespace
身份、shorthand、JSX 共享 Span 与用户 namespace 名冲突。

应用与 Docs 目录发布必须在隔离临时项目中覆盖 `outdir = "."`、源码目录、项目祖先、非空未标记
目录、产品标记不匹配、符号链接和 Windows reparse point；每个拒绝用例都要验证项目及外部 sentinel
字节不变。成功路径必须覆盖新目录首次声明、重复构建删除 stale、构建失败保留 last-good，以及 Docs
route shell/public 资源与返回 inventory 一致。危险祖先用例不得把共享系统临时目录作为删除候选。

### 3.4 Wake Federation

验证生产动态预检时，先构建当前的 npm 模块和原生绑定。设置 `WAKE_SYSTEM_BROWSER_PATH`
指向系统 Chromium，准备 PATH 中的 OpenSSL 或用 `OPENSSL` 指定可执行文件。运行
`corepack yarn workspace @crab-dev/wake test:federation:dynamic`。用例仅为本机测试进程
信任临时证书公钥，在 HTTP/2 服务器上模拟 300 ms 往返和 20 Mbps 共享带宽。每次使用全新浏览器
配置，测试 immutable、禁用缓存和 no-store，并单独检查仅允许同源 URL 的 CSP 回退。
设置 `WAKE_FEDERATION_SAMPLES=20` 可记录每种缓存策略
20 次导航到首个和全部六个挂载完成的耗时，以及服务端请求和 Resource Timing。回归断言检查
内嵌清单只需一次锁请求、Brotli 传输、请求重叠、正文传输次数、样式和卸载结果。
用 `test:federation` 检查 Gzip、Brotli 和原文协商、解压后摘要与旧锁兼容性。
耗时只用于对照，不设固定阈值。

- Contract JSON 固定 schema/runtime ABI、camelCase 字段、Asset/Type/Shared shape 与稳定 `FED_*` 码；
  unknown field、错误 schema/ABI、类型 build drift、MIME/SHA-384 和 production HTTP lock 必须失败；
- canonical identity 对 map 插入顺序、set-like shared offer/requirement 顺序和部署 URL 不敏感，但对
  有语义的 CSS/同步资源顺序、内容 hash、package
  context、policy、expose mode/scope 与 browser target 敏感；不得包含 numeric module ID 或进程身份；
- 配置覆盖 disabled opt-in、name、严格 HTTP(S) URL/origin、entry/traversal、expose 规范化、isolated
  scope/open ShadowRoot、host-rendered 无 ShadowRoot、bare shared specifier、strict version 和 singleton
  coherence group；
- bundler 覆盖 Application/Expose/DynamicImport/SharedFallback root、多个 expose 公共 chunk、1/4 worker
  确定性、remote dynamic import lowering，以及静态 import/require/跨 container cycle 诊断；
- production candidate 覆盖 application retained/one-shot 与 container/shared transient views 同代、声明
  identity 单次冻结，以及 application/Federation/types/manifest/bootstrap/hidden-map 完整候选一次发布；
- 浏览器 runtime 覆盖 host-first/loaded-first/fallback、多版本、冻结 singleton/coherence group、并发
  single-flight、build generation 隔离、SRI/CORS/MIME/timeout 与 `explain()` 决策；
- Rust/Node 控制面用例覆盖声明 bundle/editor 解析、types-only 更新、isolated remount 与 full reload；
  development snapshot 生命周期还必须覆盖数百个无客户端 generation 的两代上界、旧 build lease
  跨大量 types-only 更新仍可取 lazy asset、双连接 refcount/最后断开回收、非法/跨 remote/>8 替换不
  增长，以及 known-build 404、reserved public/SPA 隔离与 pruned-build typed 410；
- 真实 Federation WS 测试必须执行 canonical lease/ack 和 connection-local full reload。跨 origin HEAD
  必须能读取 exposed control headers；header/body 损坏或 remote/build 不匹配只能产生 `FED_NETWORK`，
  equal-generation 控制不能刷新页面。重连 ack 必须检测 current build/generation gap；相同 build set 的
  cursor 推进仍要发 lease。多 mount 重名 container 必须失败，一个 remote 的 65+ 帧不得 lag sibling
  socket。HTTP 410 请求不得向其他 socket 广播；production Manifest development metadata 不得把 asset
  context 切到开发模式，production accepted Manifest cache 保持原契约；
  Chromium E2E 覆盖 host-rendered AOT DOM 与两个 JSX 入口的共享、Context 传递、并行隔离实例和 Shadow CSS/portal，
  以及 remote entry、async chunk 和生产压缩 lazy chunk 的 Source Map。
- `browser-conformance` CI 在存在受审系统浏览器的目标上显式运行
  `cargo test --locked --offline -p wake_test --test federation_chromium -- --ignored --nocapture --test-threads=1`；
  该用例必须验证真实 host `import("remote/expose")`、host singleton 复用、remote fallback/standalone
  不执行，以及 remoteEntry/expose Source Map 的 `wake://remote@buildId/` 命名空间。
- editor 类型控制面覆盖未变化 Manifest 不下载 bundle、仅 `dev_follow` probe、失败保留旧 index 并重试、
  pinned remote 的 lock/build/Manifest/type 摘要一致性，以及关闭 monitor 后不再启动同步写入。

### 3.5 Docs

本地与 CI 的 architecture 作业统一使用 `corepack yarn docs:ui:test`，覆盖开发加载器、组件控件、
展示接口注册、默认回退、Context、异常和导航操作。该入口需要构建好的 npm 模块、CLI 和测试宿主。
`corepack yarn workspace @crab-dev/wake typecheck` 验证公共 props。`fixtures/docs-ui` 的默认、局部和完整覆盖配置都须完成开发与
生产构建。在真实浏览器检查子路径、搜索快捷键与焦点、前进后退、明暗主题、移动导航、Demo iframe
与源码操作，并比较 inline/Portal 探针的计算样式。自定义 UI 的刷新失败须保留旧产物并能修复重试。

- Frontmatter 必填字段、重复 route、MDX 静态属性，以及 multiline side-effect/import-from/export-from/
  literal dynamic import；普通字符串、模板、注释、import attribute 同值诱饵和非字面量 dynamic import
  必须保持原样；
- `PageIdentity` 的 id/source/generated/decoded+encoded route 单点派生，非 UTF-8 显式诊断，以及 `%`、
  `#`、空格、中文、大写 percent hex、unsafe encoded slash/backslash 与 no-double-encoding；
- 重复 heading 的 metadata/DOM ID 同源，以及 direct refresh、client navigation、静态 decoded shell 和
  runtime encoded lookup 一致；
- 两个 checkout 根的页面、registry、Source Map 字节一致；真实 generated/source 相对文件名、synthetic
  wrapper unmapped、typed ESM/node 映射和同一行 generated-only 终止段；
- Demo glob、Preview、主题、Props/JSDoc 和 API 表；
- Components 模式的 Controls、默认值、显式 unset、hash round-trip、视口和错误恢复；
- `base_path`、404 外壳、public 资源和静态托管路径。
- 聚合挂载冲突、lazy single-flight、按 mount 隔离的 Live Reload、事务回滚和根/子 manifest。

### 3.6 Node API

CI 与发布在 Node 26 上验证。涉及 Node API 兼容性的变更还应单独核实最低支持版本和 Node 24，
支持范围见 [Wake 包清单](../npm/wake/package.json)。

- ESM/CommonJS 导出一致；
- build、bundle、BuildContext、应用/文档服务器和事件，包括 CLI/Node 的 `minify + sourceMap` 组合；
- AbortSignal、关闭幂等、async dispose 和结构化错误；
- experimental 句柄 dispose、字符串便捷入口和 TypeScript 声明；
- Wake 与 Wake Core 的版本、文件清单和可选依赖分别匹配各自的五个平台包。

### 3.7 AOT DOM 测试系统

- `wake_ecma_vm` 的 V8 realm、Promise job、异常位置、终止和 handle 生命周期；除该 crate 外
  任意 workspace crate 直接依赖 `deno_core` 都必须被架构门禁拒绝；
- fast DOM 在应用模块求值前完成 same-realm 安装，满足
  `globalThis === window === self` 和 `document.defaultView === globalThis`，每个 suite 后
  清除挂载、DOM、timer、storage 与网络状态；
- `@crab-dev/wake/test/dom` 通过项目解析出的 AOT DOM 实例挂载，覆盖原生交互、
  重挂载、手工与自动清理，以及清理超时后的隔离；
- Chromium BrowserContext/page 隔离、真实 keyboard/pointer/default action、focus/selection、
  CSS/layout、导航、accessibility、截图、network interception 与 V8 coverage；
- 浏览器网络拦截先于模块图求值启用；桥接函数安装前到达的请求必须保持暂停并在现有请求
  超时预算内等待就绪。用可观察 getter 强制先发生一次缺失读取，再安装桥接函数，验证请求
  恰好交付一次；桥接函数始终缺失时须有界失败，不能放行请求或无限等待；
- fast DOM 与 Chromium 对 Wake conformance manifest 的差分结果；layout、原生输入与截图 只接受真实 Chromium 证据；
- 显式测试 API、hooks、focus/skip/todo/each、assertion count、function mock/spy、网络 mock、
  现代 async clock、外部 value/DOM/accessibility/visual snapshot；不得把 Jest automock、mock
  hoisting、legacy timer、inline snapshot 或 Babel coverage 当作 Wake 能力；
- V8 range coverage 经 Source Map 回映原始 JS/TS/JSX/TSX，并在 cold、warm 与 watch rerun 中
  产生同一规范化 Wake schema。函数统计只接受 V8 range 起点精确命中 emitter-owned 真实函数
  map anchor，不对函数起点做 floor lookup；preserve-CJS 合成 export getter 必须排除，空源 arrow/method 仍按
  真实锚点计入；
- reverse-dependency watch 只重跑受影响 suite，但每轮获得干净 realm 或 BrowserContext；浏览器
  进程可以复用，页面、module registry 与 DOM 状态不能复用；
- 无限循环、host/browser panic 或 crash、协议损坏、资源 origin 伪造、取消和关闭不泄漏调用
  进程、端口、profile、page 或 V8 handle；
- CLI、Node `runTests()` 和 `TestContext` 经过唯一持久 host session，返回同一稳定结果与事件模型；
- Windows 和 Linux x64 对 reviewed major 151、152、155、156、157 或 158（Windows 另含 159）执行显式 browser path、CDP lifecycle、AOT DOM、
  screenshot 和 coverage conformance；完整 CI 的 macOS x64 在具备不可变 runner 清单证据的 reviewed major
  150、151、158 或 159、macOS arm64 在 reviewed major 150、152、157、158 或 159 执行同类功能 smoke，
  但不计入 stable conformance；Linux ARM64 执行完整非 browser 合同并保存 `unavailable` 证据。
  macOS Intel 使用镜像预装的 Chrome for Testing，CI 和发布消费均验证其实际 CDP 身份。
  浏览器二进制不得进入平台包，任何平台都不得在门禁内下载替代浏览器。

## 4. Miri 与 Loom 分工

Miri 用于 `ModuleAst` 自引用持有者等 Rust 自有 unsafe 内存模型。V8 是外部原生引擎，不能用
Miri 结果替代 isolate/handle/termination 的真实进程测试；这些生命周期必须由普通测试、崩溃
fixture 和适用平台的 sanitizer/leak gate 覆盖。涉及 crossbeam 的长时并发用例在 Miri 下按已知
限制跳过，由普通并发测试和 Loom 接管。

Loom 使用 `RUSTFLAGS="--cfg loom"` 穷举 single-flight 与可建模的 test-host session/关闭协议。
普通 workspace test 不能替代 Loom，Loom 也不覆盖 V8、Chromium、resolver、bundler 或服务器
端到端行为。

## 5. Benchmark 门禁

CI 当前执行：

```bash
node fixtures/2k-modules/verify-project.mjs
cargo test -p wake_bundler --test performance_invariants --release
cargo bench --workspace --bench '*' --locked --offline --no-run
cargo bench --locked --offline -p wake_bundler --bench northstar -- --test
```

Lint 的专用基线为 `cargo bench -p wake_lint_core --bench lint`，覆盖 16 KiB 与 128 KiB
源码的冷解析/规则执行吞吐；`scripts/performance/run-performance.mjs --mode key` 会把该基线纳入
跨 revision 的 Criterion 报告，并与 parser/compiler 等关键路径共同执行回归判定。
  独立 Performance 工作流的完整 `canary` 运行另外从既有 artifact 汇总最多 30 份相同记录环境与
  benchmark 定义的历史样本，报告中位数/MAD。该历史汇总只报告；它尚无可验证的固定物理
  runner 和逐 benchmark 噪声阈值，因此不作为阻断门禁。原始 Criterion artifact 与轻量
  `report.json` 快照保留 90 天，查询失败会在 Performance job summary 标出。

先生成并验证 Northstar 输入，再检查合成图 edit-one 的加载、解析、链接与代码生成工作量。
编译全部基准后，以测试模式运行 [Northstar](performance/NORTHSTAR-BASELINE.md)，校验每轮重建范围、冷构建等价性、
开发脚本和 Source Map。共享 runner 上的绝对毫秒数仅用于观察趋势。

PR 的 Performance 工作流另在同一 runner 上对比目标提交和当前提交。打包分片包含 Northstar 四个
常驻会话场景、CLI 构建、采样峰值 RSS、体积和真实开发服务的刷新。需要 Node 22.15+、Python 3
和本机回环网络。运行下列命令时，当前工作树应对应待测提交，替换目标分支名即可切换基线。

```sh
node --test scripts/performance/*.test.mjs
node scripts/performance/run-performance.mjs --mode key --shard bundler --base origin/canary --head HEAD
```

在 `.wake-performance/` 查看 `summary.md`、`report.json`、`criterion/` 和 `application.json`。
每次 PR 更新完成后由[独立工作流](../.github/workflows/performance-comment.yml)合并两份报告并更新同一条评论。
相对阈值、复测和启用条件见[性能对比](PERFORMANCE.md#7-性能对比与历史基线)。
样本下限、跨平台规模测试、真实消费体积和可选的 Avatar 浏览器验证见[分层报告](PERFORMANCE.md#18-分层性能报告)。

`typed_pipeline_owned_payload_never_grows_and_shrinks_in_aggregate` 使用四个
完全自有的源码 body、冻结旧实现 body/字节数和 typed ceiling；它直接比较 optimized-program emitter 的
JavaScript payload，因此不含 bundler runtime/header 或 source-map trailer，并断言逐例 `new <= legacy`、
聚合 `new < legacy`。`minify_owned_corpus_never_grows_and_improves_in_aggregate` 另以最终 bundle 字节执行一层
集成门禁。JS/TS/JSX/TSX lowering 变体、重解析、Node 差分和 mapped/unmapped 相同由同一 acceptance crate
的独立矩阵覆盖；局部候选的非增长性质由 typed pass/inline/mangle token-cost 正反例约束。
旧实现只保留审阅过的 body 与数字基线，不保留可执行 fallback。任何性能数字仍须按
[PERFORMANCE.md](PERFORMANCE.md) 保存环境信息。

## 6. 发布门禁

在变更分支运行 `corepack yarn changeset`，选择受影响的公共包，提交生成的 Markdown。
[Changesets 固定版本组](../.changeset/config.json)中的公共包按本批最高升幅一起发布。成功的 `canary` push CI 会创建或刷新 Changesets Release PR，
其中包含 Cargo 和 npm 版本、精确内部依赖、锁文件与变更日志。合并后的提交须再次通过 CI。
仓库 Actions 需允许创建 PR，`npm-release` 环境需允许默认分支 `canary` 部署并提供原有 npm 发布凭据。
手动运行 `Release npm packages` 可以演练至发布前消费矩阵。VSIX 沿用 `vscode-css-v<version>` 标签。

macOS ARM64 浏览器与原生 lint 在同一轮运行中串行，原生包构建保持并行。发布阶段同时申请的 ARM64 runner 从三个降至两个。
自动发布遇到 macOS ARM64 runner 容量不足时，`release-macos-retry.yml` 在 2 分钟和 5 分钟后最多各重试一次。
只在原运行仍对应当前 canary、所有失败任务均未获得 runner 且 GitHub 注释同时确认分配失败与 ARM64 容量不足时，
重跑未成功的任务及其下游。人工取消、代码错误、发布步骤已启动、手动演练和分支前移均不自动重试。
重试无需 npm 发布权限，沿用原发布流程的检查和环境审批。

对于已合并且尚未发布的版本，工作流检出 CI 验证过的 SHA，执行以下门禁。如果构建期间
`canary` 前移，后续通过 CI 的分支头可在没有待处理 changeset 时接续该版本，并重新构建、审计其产物。

1. 运行 workspace test、clippy 和许可证检查。`verify` 通过后，`macos-validation` 复用同一运行的 JS 和 WASM 产物，
   与各平台构建并行执行 macOS 双架构完整浏览器测试和 ARM64 原生 lint。手动演练也执行这些检查，自动发布必须等它们全部通过；
2. 在 Windows、macOS x64/arm64、manylinux glibc 2.28 x64/arm64 构建；
3. 审计 15 个不可变 tarball 的版本、许可证、文件和体积。五个完整平台包必须包含唯一 Node binding、
   `bin/wake[.exe]`、`test-host/wake-test-host[.exe]`、可复算 checksum/build ID 的 native manifest、
   SPDX SBOM 与第三方许可证清单。五个精简平台包逐字节复用对应共享引擎和启动器，不带测试宿主。
   两种发行包都将 `wake-launcher[.exe]` 重命名为 `bin/wake[.exe]`，启动器不得超过 1 MiB。
   两种入口包的 `dist/bin` 都只保留 `wake.mjs`。独立准备步骤中的 Rusty V8 target 归档必须先匹配固定 SHA-256，再以本地 archive
   输入 locked/offline Cargo build；仓库和平台包不得包含第三方源码、浏览器、下载器、install
   script 或该归档；
4. 在 Windows 原生发布 leg 中把主包、AOT DOM、CSS 和五个平台包打成本地 tarball，以 Yarn 4.19 PnP 构建 Components fixture，并检查工作台控件与图标导出、带哈希的 CSS 链接和工作台样式；
5. 发布前在五个目标平台使用 Node 26，以本次构建的主包、AOT DOM 包、CSS 包和 matching
   platform package 本地 tarball 先生成 lock、再执行 `npm ci --ignore-scripts`；外部已发布依赖可以来自 registry，
   但四个待发布包必须保持可验证的 `file:` 来源，消费项目必须位于源码 PnP 根之外。每个组合检查
   `wake lint` 与 CommonJS/ESM Node `lint()` 对同一错误源码的诊断、退出状态，并执行 `wake test`、
   `runTests()` 和长期 `TestContext` lifecycle。两种发行包均比较 npm 启动器与原生 CLI 解析同一
   TypeScript 样例的 JSON 结果。将启动器复制到缺少共享引擎的目录后，应退出 2，
   输出 `WAKE_CLI_ENGINE` 和所需文件名。Unix 目标还需核实启动器和完整包测试宿主的可执行位。
   另用 `scripts/release/check-default-install.mjs` 在回环地址提供本轮 tarball，
   分别只安装 `@crab-dev/wake` 或 `@crab-dev/wake-core`，保留默认可选依赖，禁用安装脚本。
   核实只解析匹配的本机平台包，并通过实际命令和 Node API 检查版本。发布时另校验安装体积预算。
   Node 26 在 Windows/Linux x64 上以系统 Chrome、Edge 或 Chromium，分别针对
   Windows 与 Linux x64 对 reviewed major 151、152、155、156、157 或 158（Windows 另含 159）执行 blocking conformance；在 macOS x64 上以 reviewed major 150、151、158 或 159、macOS arm64
   上以 reviewed major 150、152、157、158 或 159 执行
   blocking AOT DOM/browser/screenshot 功能 smoke；两者都从 `wake.test.v1` 结果校验 family/major 并
   上传证据。Linux ARM64 不伪造或 skip 浏览器测试，而是依据 immutable hosted-runner inventory
   生成 blocking、machine-readable `unavailable` 证据；其 clean install 与全部非 browser smoke
   仍必须成功。任何可用目标找不到浏览器或版本不匹配都阻止发布，不得放宽范围或下载自愈；
6. 只有上述本地 tarball matrix 全绿后，才先发布平台包、最后发布主包；
7. 发布后在全部目标平台使用 Node 26 执行注册表干净安装与构建 smoke，同步复核上述
   per-target browser evidence，并再次证明 stable readiness 仍为 blocked。完整平台包的硬上限为 64 MiB
   packed / 192 MiB unpacked，超过 56 MiB packed 发布 warning。精简平台包上限为 32 MiB packed，
   binding 单独上限为 20 MiB gzip。正式发布的 Windows x64 默认安装还按实际安装的包集合核算，
   完整版上限为 41 MiB 压缩 / 111 MiB 安装，精简版为 15 MiB 压缩 / 40 MiB 安装。
   PR 使用快速编译配置，检查启动器体积、依赖选择和消费行为，单独对比前后版本。
   运行期不得下载 CLI、host 或浏览器。

注册表写入前再次确认该 SHA 仍是 `canary` 分支头。中途失败时可重跑失败 job，继续使用本次已审计的
tarball。已存在的包须与本地产物的 SHA-512 相同才会跳过。内容冲突时提交修复 changeset，由下一份
Release PR 统一升版。主包成功后由 CI 记录版本标签。

Wake Test 仍是 experimental。除上述通用发布门禁外，转为 stable 前还必须同时满足：从 registry
lock 记录固定并审计 Deno/V8 与私有 DOM adapter 的来源、checksum、许可证和 SBOM；在五个平台执行 fast DOM
与同一 exact-major Chromium AOT DOM conformance matrix；`stable-readiness` 必须从当前明确的
`ready: false` 变为五目标 `ready: true`，macOS experimental smoke 和 Linux ARM64 unavailable 都不能
算作替代证据；验证 browser/host crash 与取消；证明 source-mapped coverage、snapshot
和 watch 冷热等价；确认平台包没有浏览器制品且仍满足 GLIBC 2.28、白名单和体积上限；删除活动
代码、类型、配置和文档中的 Jest、Boa、jsdom 与 Node-API test-runtime 兼容路径。门禁缺一项时，
CLI、Node API 和 npm test entry 都不得标记 stable。
