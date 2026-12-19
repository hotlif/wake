# ADR 0115: Rust 统一实现 Wake 命令行

- Status: accepted
- Date: 2026-12-20

## Context

同一份 TypeScript 输入经过两个命令入口时，Rust 按扩展名选择语法，npm 入口只区分
脚本与模块。两套参数解析、帮助、诊断和终端恢复逻辑还会分别决定退出码。
例如 `test --watch --ui plain` 在 TTY 中仍可能接管键盘。

将独立 CLI 和 Node 扩展一起打入平台包会重复分发两份编译器与应用层。另一方面，
在用户的 Node 进程内运行命令会把信号处理、终端模式和退出操作带入宿主。
需要同时保留命令的进程隔离、Cargo 独立程序和现有 JavaScript API。

## Decision

`wake_cli` 的 Rust 库统一负责命令解析、帮助、终端、诊断、报告与退出码。
Cargo 的 `wake` 直接链接该库，可独立于 npm 和 Node 运行。npm 启动脚本定位当前平台包，
在子进程中执行 `bin/wake[.exe]`。该文件由 `wake_launcher` 构建，在自己的进程中加载
同包的 `.node` 并调用私有 C 入口 `wake_cli_main_v1`。它只传入参数并接收整数退出码。

`wake_node` 在同一动态库中提供两个独立入口。C 入口调用 `wake_cli`，运行时无需
Node 进程或 N-API 符号。JavaScript 用户仍通过原有导出调用 Node-API。构建、开发服务和
测试会话继续由 `wake_app` 管理，测试执行仍在独立的 `wake-test-host` 中。

## Invariants

- 壳层之间只允许 `wake_node → wake_cli`，仅用于组装上述 C 入口。其他工作区 crate 不得
  反向依赖壳层。`wake_launcher` 只使用标准库和 `libloading`，不链接任何工作区 crate。
- 原生启动器从自身可执行文件的位置确定平台包根目录，使用编译时确定的扩展文件名。
  禁止从工作目录、PATH 或运行时环境变量选择动态库。文件或符号缺失时明确失败。
- `wake_cli_main_v1(argc, argv) -> i32` 的参数包含程序名，长度为 `usize`。每个参数
  是调用期间借用的 NUL 结尾字符串，Windows 使用 `u16`，Unix 使用 `u8`。不跨库转移
  Rust 对象或内存所有权，panic 不得跨越 C 边界。该符号不向 JS 导出。启动器在主线程
  调用一次，动态库保持加载直到进程退出，避免信号处理器或线程退出时访问已卸载的代码。
- npm 启动器按原始参数数组启动原生程序，保留工作目录和 TTY。禁止拼接 shell 命令。
- 只有 Rust CLI 进入终端原始模式并负责恢复。`--ui plain` 和 `--progress` 禁用交互按键。
  机器报告与提示分流，重定向后的 JSON 或 JUnit 可直接消费。
- 两种发行包各自解析同版的平台依赖。完整包提供测试宿主，精简包保持按需显式提供宿主的契约。
  直接运行平台包的原生程序时，优先使用显式指定的 `WAKE_TEST_HOST_PATH`，
  完整包默认从同一包的 `test-host/` 目录加载宿主。
  缺少平台程序时显式失败，禁止运行时下载或回退到另一套命令实现。
- Node API 继续在进程内调用 N-API。命令行专属的报告、输出和交互选项不进入 Node 测试请求。

## Evidence

- `crates/wake_cli/src/lib.rs`、`console.rs` 和 `dashboard.rs` 负责命令与终端状态。
  共享终端与诊断夹具在原生实现处验证。`src/main.rs` 保留独立程序入口。
- `crates/wake_launcher/src/main.rs` 与 `crates/wake_node/src/cli.rs` 分别消费和导出同一版本的
  C 入口。`npm/wake/test/shared-engine.test.mjs` 验证扩展缺失、参数传递与工作目录。
- `npm/wake/src/bin/wake.ts` 和 `npm/wake/src/loader.ts` 负责 npm 启动与平台定位。
- `npm/wake/test/cli.test.mjs` 通过真实 npm 入口验证面向用户的行为。
  `npm/wake/test/api.test.mjs` 独立覆盖 Node API。

## Consequences

平台包内只保留一份编译器和应用层。Node 扩展增加终端依赖，原生启动器必须与同包扩展配套。
每个平台需分别验证无 Node 宿主的动态加载、Node 导入、安装大小和命令启动成本。依赖旧版
npm 帮助文案或错误分类的脚本可能需要调整。此前已安装的发行版继续使用各自锁定的产物。
精简包仍排除测试宿主和浏览器 WASM。

## Validation

运行 `cargo test --locked --offline -p wake_cli -p wake_launcher`、两个架构门禁、
`corepack yarn workspace @crab-dev/wake test:cli` 与 `test:addon`。
从两种打包产物独立安装并执行版本、帮助和构建命令，验证完整包测试及精简包缺少宿主的诊断。
同时直接执行安装的 `bin/wake`，与 Cargo 程序、npm 启动脚本对照参数错误、诊断、报告和退出码。
在真实终端核对信号与状态恢复。缺少扩展、ABI 不匹配或出现对 Node 符号的强依赖时阻止发行。

## Supersedes

None.

## Amends

- [ADR 0003](0003-compiler-and-shell-boundaries.md): 限定新增的壳层依赖 `wake_node → wake_cli` 和独立原生启动器的依赖范围
- [ADR 0016](0016-interactive-terminal-console.md): 终端状态机与命令夹具由 Rust 独占，npm 通过真实进程验证同一行为
- [ADR 0017](0017-source-located-terminal-diagnostics.md): 终端代码框的双端实现合并为同一个 Rust 渲染器，保留诊断 DTO 与夹具
- [ADR 0029](0029-node-contract-and-federation-control-ownership.md): 决策 1 中 npm 命令的 Federation 参数解析和呈现交给 Rust CLI

## Removal plan

同步移除 npm 专属的命令解析、终端编辑、摘要和报告实现及其专用依赖。平台包不再携带
完整的 Cargo 可执行程序。未来改变参数布局时升级 C 符号版本，随同一平台包原子更换两端。
