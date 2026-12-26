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
- Microsoft TypeScript v7.1.2 使用 tsc/testdata 下 compiler 和 conformance 及对应 reference。只接受明确的解析错误码、已识别的类型错误或有对应产物且没有错误记录的用例。多目标预期必须一致。跳过虚拟文件、未确定的诊断、缺失或歧义参考及非 UTF-8 输入。若文件以编译指令和 hashbang 开头，按 tsc 测试入口移除 hashbang 前的指令。显式 CommonJS 目标的动态 import 使用单参数语法。TS 产物含顶层 await、顶层 using、import.meta 或运行时模块声明时按模块重解析，其余按脚本重解析。这里不衡量类型检查能力。
- Babel Parser Fixtures 使用套件 options.json 替换分组默认配置，单个用例再覆盖套件配置。按 sourceType 和插件选择模式。Babel TS 模式要求使用 namespace 声明标识符命名空间，并在声明处导出成员。throws 或 output.json 的非空 errors 表示应拒绝。排除 Flow 专属目录及依赖 Flow 插件的用例，不计入用例总数和跳过数。JSX 和 ESTree 共享配置启用 Flow 时，根据参考 AST 排除 Flow 类型参数、类型转换和类型注解，保留普通语法用例。无法模拟的其他选项和扩展格式按跳过原因统计。JSX、TS 和 TSX 沿用 Wake 的模块语义，HTML 注释按 Babel 的脚本或模块模式处理。显式清空插件配置时关闭装饰器。按上游 ES 年份目录或模式归组。
- 本地 regressions 按文件扩展名选择语法，文件名含 .invalid. 表示应拒绝。例如 mixed.invalid.js 验证空值合并与逻辑运算混用时必须有括号。
- 普通语法负例只检查 Wake 是否发出错误，不比对错误码、位置或区分早期错误的具体子阶段。合法用例检查解析诊断、语句和表达式跨度，运行语义分析、代码生成和 JS 重解析。没有比对两棵 AST 或运行时行为。分组统计不能代表对某版标准的完整支持率。

## 区分配置、源码和产物错误

Babel 的起始位置选项由测试适配器校验。起始行大于 1 时必须同时指定列和偏移量。适配器比对上游配置错误文本，并继续对合法源码执行完整正例流程。

部分 TypeScript 用例测试语法树或特定目标的降级，即使保留的现代 JS 存在早期错误，上游仍可能接受源码。使用 Node 24 对原始输入独立执行类型擦除和静态解析，记录重复默认导出、重复构造函数、不可见私有名、解构 catch 绑定冲突和严格模式 with。Node 擦除器不支持 with 时使用上游 TypeScript 的 JS 参考产物。生成程序不执行用例，不读取 Wake 的生成代码。

以下命令接收两个已解包的固定版本源码根目录。更新上游时请复核差异，尤其要确认导入擦除、TS 重载和脚本模式没有造成误判。

```sh
node --experimental-vm-modules conformance/syntax/check-erasure.mjs "$BABEL_ROOT" "$TYPESCRIPT_ROOT" > .tmp/erasure-errors.json
diff -u conformance/syntax/erasure-errors.json .tmp/erasure-errors.json
```

日常测试使用 Rust 和已审核的参考文件。参考绑定到原始内容的 SHA-256。原本为正例的冲突输入必须在源码阶段报告匹配的诊断，接受输入、出现其他错误或仅在 JS 重解析时失败都会触发门禁。参考规则与配置错误纳入输入指纹。原有负例继续使用上游预期。

## 如何维护

报告位于 `.tmp/wake-conformance/reports/<suite>.json`。counts 和 groups 中的数组依次为通过、失败、跳过。stages 按原因计数，details 给出非通过 ID 和首条诊断。ID 取自用例相对路径，Test262 附加运行模式。并行执行后按 ID 输出。单例超时约 15 秒、panic 或进程异常会中断命令，不允许写成已知失败。

check 逐 ID 比较，新增、删除、通过转失败或跳过、失败阶段或跳过原因改变、输入指纹变化均返回非零。改善会列出并允许通过。要保留改善，请显式执行 `cargo syntax update --offline --suite test262` 等命令并审查相应 JSON。普通 CI 只读。PR 同时使用 `--previous` 比较目标分支已通过的 ID，防止重写基线掩盖回退。

升级上游请单独提交 sources.toml 中的固定提交、压缩包 SHA-256 和更新后的基线。核对元数据格式及新增、消失、跳过、失败用例。上游源码和运行报告不要加入 Git。三个上游的许可证以固定版本仓库为准。
