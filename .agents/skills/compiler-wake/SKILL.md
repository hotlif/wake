---
name: compiler-wake
description: 处理 Wake 单模块 JavaScript、TypeScript、JSX 的解析、符号绑定、语义转换、压缩、代码生成和 Source Map 问题。适合定位错误输出或设计编译优化。模块图与 DOM 运行时各有独立入口。
---

# 用一段源码找出第一次语义偏差

保留文件扩展名、目标环境、模块格式和触发选项。把输入缩到仍有差异的表达式或声明。
先确认复现路径。`crates/wake_compiler/src/lib.rs` 的 `transpile_module` 关闭压缩，
生产压缩或依赖图才触发的问题需要保留真实构建入口。

## 按症状选观察点

从 `wake_compiler_core` 的 `parse_module`、`optimize_module`、`emit_module` 之间寻找最早错误的事实。

- **解析或诊断**　比较 token、语法模式、节点范围和恢复后的下一条语句。为同一歧义保留合法与非法输入，
  如 TS 泛型和 TSX 标签。检查诊断指向原文的范围。
- **绑定或模块请求**　用同名的局部变量、导入别名和嵌套作用域区分文本与绑定。
  核对 `wake_ecma_semantic` 的解析结果和结构化请求。符号 ID 仅在所属语义模型中比较。
- **变换或压缩**　记录求值顺序、次数、接收者和抛错位置。用带副作用的 getter 或短路分支检验提取、
  折叠和删除。只在生产构建发生时检查传入的 `OptimizeLinkFacts`，区分上游事实错误和优化器误用。
- **生成或映射**　分别检查生成代码、原始位置与合成片段。用 CRLF 和非 BMP 字符区分字节偏移与 UTF-16 列。
  比较启用和关闭映射的 JS 字节。单模块定位正确而拼接后出错时再看分块放置。

## 选能证明语义的测试

`crates/wake_compiler/tests/` 下的 `transpile.rs`、`public_api.rs`、`source_map.rs` 分别覆盖转译、
公开结果和映射。压缩问题从 `crates/wake_bundler/tests/minifier_acceptance.rs` 或
`minifier_syntax_matrix.rs` 选择相邻案例，再下钻到首个出错阶段。优先比较可执行结果和副作用轨迹，
输出形状本身有契约时再固定字节。
