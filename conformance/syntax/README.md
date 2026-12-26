# Wake 语法基线

从仓库根运行。工具是独立 Rust 工作区成员，不进入产品依赖。首次运行需要 Cargo 依赖、HTTPS、curl 和 tar。用例不会交给 JavaScript 引擎执行。现有的 Test262 ES2024 运行时门禁继续独立运行。

```sh
cargo test --locked -p wake_conformance
cargo syntax check
cargo syntax check --suite regression --offline
cargo syntax failures --suite typescript
cargo syntax run --suite babel
```

`cargo syntax` 默认执行 check。Cargo 别名禁止 Cargo 联网，首次运行上面的 test 命令先获取 Rust 依赖。测试源由工具按需下载到 `.tmp/wake-conformance`。每次验证压缩包的 SHA-256 并重新提取指定目录，结束后清理本次解压目录。加 `--offline` 禁止下载缺失的上游压缩包。用例可按 test262、typescript、babel 或 regression 选择。run 只生成报告，failures 还逐项输出失败和跳过原因。

## 如何判断

- Test262 使用 test/language 的 JS，剔除辅助模块 _FIXTURE。普通脚本分别运行 sloppy 和 strict，onlyStrict、noStrict、module、raw 按上游标记运行。parse 和 early 预期语法错误，resolution 和 runtime 仍要求语法通过。严格脚本加一行严格指令。按已映射的最新 features 年份归组，提案和无法确定年份的用例单列。
- Microsoft TypeScript v7.1.2 使用 tsc/testdata 下 compiler 和 conformance 及对应 reference。只接受明确的解析错误码、已识别的类型错误或有对应产物且没有错误记录的用例。多目标预期必须一致。跳过虚拟文件、未确定的诊断、缺失或歧义参考及非 UTF-8 输入。这里不衡量类型检查能力。
- Babel Parser Fixtures 继承父目录 options.json，按 sourceType 和插件选择模式。throws 或 output.json 的非空 errors 表示应拒绝。JSX 目录按普通 JSX 处理，专用 Flow、无法模拟的选项和扩展格式单独统计。JSX、TS 和 TSX 使用 Wake 的模块语义。按上游 ES 年份目录或模式归组。
- 本地 regressions 按文件扩展名选择语法，文件名含 .invalid. 表示应拒绝。初始已知缺口也保留在基线中，例如 mixed.invalid.js。
- 负例只检查 Wake 是否发出错误，不比对错误码、位置或区分早期错误的具体子阶段。合法用例检查解析诊断、语句和表达式跨度，运行语义分析、代码生成和 JS 重解析。没有比对两棵 AST 或运行时行为。分组统计不能代表对某版标准的完整支持率。

## 如何维护

报告位于 `.tmp/wake-conformance/reports/<suite>.json`。counts 和 groups 中的数组依次为通过、失败、跳过。stages 按原因计数，details 给出非通过 ID 和首条诊断。ID 取自用例相对路径，Test262 附加运行模式。并行执行后按 ID 输出。单例超时约 15 秒、panic 或进程异常会中断命令，不允许写成已知失败。

check 逐 ID 比较，新增、删除、通过转失败或跳过、失败阶段或跳过原因改变、输入指纹变化均返回非零。改善会列出并允许通过。要保留改善，请显式执行 `cargo syntax update --offline --suite test262` 等命令并审查相应 JSON。普通 CI 只读。PR 同时使用 `--previous` 比较目标分支已通过的 ID，防止重写基线掩盖回退。

升级上游请单独提交 sources.toml 中的固定提交、压缩包 SHA-256 和更新后的基线。核对元数据格式及新增、消失、跳过、失败用例。上游源码和运行报告不要加入 Git。三个上游的许可证以固定版本仓库为准。
