# @crab-dev/aot-dom

Wake 在构建时生成浏览器的 DOM 操作。这个包提供 TSX 类型、两个 JSX 入口和动态组合所需的辅助函数。
生产代码按需导入。组件是普通函数，每个挂载实例初始化一次。

```tsx
import { mount, useState } from '@crab-dev/aot-dom'

function Counter() {
  const [count, setCount] = useState(0)
  return <button disabled={count >= 10} onClick={() => setCount(count + 1)}>{count}</button>
}

const dispose = mount(document.getElementById('app')!, <Counter />)
```

Wake 会为 JSX 中读取的状态和 props 生成更新逻辑。上例的按钮文字和 `disabled` 都会随 `count` 更新。

## 直接调用运行时

绕过 Wake 编译、直接调用 JSX 运行时的代码可用 `useCell` 获取显式读取函数，
用 `bind` 声明需要重新读取的属性。

## 发布组件库

发布组件库时，Wake 把状态导入降为 `useCell` 的本地别名。已有读取在下游应用
再次打包时保持一次调用，包含函数类型的状态也不会被额外调用。应用与库应共享
同一份运行包，组件包将其列为 peer 依赖。

库产物用 `useCell` 和 `useExternalStoreReader` 标记已转换的读取。应用打包时保留依赖图中实际请求的导出名，确保生产构建裁剪未使用的导出后仍能读取同一绑定。

使用命名导出 `version` 获取正在运行的包版本。模块联邦宿主可使用此版本登记共享模块，无需在浏览器中导入包清单。

## 挂载与更新

### 不可变列表

`keyed` 用每项的稳定标识保留行。数组顺序变化时直接移动原有行。更新内容时，给变化的条目
创建新对象，其他条目沿用原引用。可以传入一个选中项读取器，让选中状态变化只刷新相关行。

```tsx
import { keyed, useCell, useList } from '@crab-dev/aot-dom'

function Tasks() {
  const [items, setItems, swap] = useList([{ id: 1, title: '整理笔记' }, { id: 2, title: '归档' }])
  const [selected, select] = useCell<number>()
  const rows = keyed(items, {
    key: task => task.id,
    selected,
    render: (task, active) => <li className={active ? 'active' : ''}>
      <button onClick={() => select(task.id)}>{task.title}</button>
    </li>,
  })
  return <section>
    <button onClick={() => swap(0, 1)}>交换前两项</button>
    <button onClick={() => setItems([])}>清空</button>
    <ul>{rows}</ul>
  </section>
}
```

只在 `render` 中读取条目与选中状态。需要局部状态、其他响应式读取或生命周期时，返回一个
组件并在该组件中使用 Hook。详见[分支与列表](./DOM.md#分支与列表)。

### 单独更新一段文字

如果列表的顺序和条目都没变，只有状态文字频繁变化，可以在创建条目时用 `createTextCell` 保存这段文字。
把读取器直接放进 JSX 子节点。在事件里用 `status()` 读取当前值，用 `status.set(value)` 写入字符串。

```tsx
import { createTextCell, keyed } from '@crab-dev/aot-dom'

function Transfers() {
  const files = [{ id: 1, status: createTextCell('等待上传') }]
  const rows = keyed(() => files, {
    key: file => file.id,
    render: file => <li>{file.status}</li>,
  })
  return <section>
    <button onClick={() => files[0].status.set('上传中')}>开始</button>
    <ul>{rows}</ul>
  </section>
}
```

在组件中为每个实例分别创建数据。多处显示同一个读取器时，写入一次会更新所有仍挂载的文本节点。
每处绑定都需要一个订阅。对只在替换整行时变化的文字，直接使用字符串即可。

### 组件库的动态输入

Wake 为函数组件的单个参数保留动态读取。支持标识符、对象字段别名、简单默认值和
剩余属性。引号字段（例如 `'aria-label': label`）也保留读取位置。默认值仅在字段为 `undefined` 时生效。动态 JSX 展开按源码顺序合并，
事件及 ref 替换后解除旧绑定。回调工厂在初始化时求值一次。需要使用最新处理器时，
可在事件回调中调用 `props.onChange(value)`。复杂、有副作用的默认值应在初始化阶段显式处理。
事件体和匿名渲染回调内的局部变量保留当次求值的快照，即使回调返回 JSX。
同一解构里重复提取同名字段、默认值引用同组绑定时，保留原生解构的求值顺序和暂时性死区。顶层局部解构中，若代码直接写入、递增或删除剩余对象的属性，整条解构保留原生快照，后续读取同一个对象。

自定义 Hook 的对象及固定长度元组可转发动态字段。调用方在组件或 Hook 顶层
使用 `const` 解构，也可以先用 `const model = useCart()` 接收，再用 `const { total } = model` 解构。编译器保留字段读取位置，普通 JS 调用者看到正常的对象或数组。
直接返回 `{ info: { value } }`、`[{ value }, update]`，或先用只供返回的顶层 `const` 命名整个对象或元组，都会保留动态字段。纯复合字段按需缓存，同一实例中输入未变时重复读取保留引用。事件和更新函数仍可直接传递。
跨包返回单一动态值时可使用显式读取函数。传给自定义 Hook 的对象字面量的动态字段
同样按需读取。组件顶层也可直接解构派生的普通对象或固定数组。简单参数可直接传值，例如 `useCart(products, keyword)`，Hook 内部按需读取，`useState(initial)` 仍只初始化一次。纯转换 `Boolean(value)` 可以自动派生，局部同名函数不参与此优化。
组件顶层的 `const filtered = products.filter(p => p.name.includes(keyword))` 和
`const total = filtered.reduce((n, p) => n + p.price, 0)` 自动随输入变化，共享惰性计算。
使用标准数组和不可变数据。普通局部函数和导入函数也能参与派生，例如 `const label = format(total)`。
组件与自定义 Hook 顶层的响应式 `const` 在首次读取时求值。输入未变时共享结果，包含数组、对象和无 JSX 的 Hook 中声明的派生值。
失去最后一个订阅者时会断开上游订阅，后续读取再校验输入版本。结果按 `Object.is` 比较，相同结果跳过下游更新。
标准的 `new Intl.NumberFormat(locale).format(amount)` 支持随输入更新。派生函数须保持纯净，特别是编译器无法检查的外部实现。把副作用放进事件或 `useEffect`。事件中的局部常量可保存当次快照。
`useSyncExternalStore` 和 `useContext` 的结果也直接当值使用。
底层运行时的 `useCell` 和 `useContextReader` 提供显式读取函数，直接传递时保持其身份。

顶层 `const config = useContext(Context)` 读取最近的 Provider，替换整个配置对象
或标量后，现有实例中的绑定和事件读到新值。普通 JavaScript 可用 `useContextReader`
显式保留读取函数。组件末尾的提前返回链、三元表达式、完整的 if/else 和有 default 且每项直接返回的 switch 支持动态分支。条件须可安全重复求值，每个分支返回 JSX、空值或布尔值。每个分支按需创建惰性挂载操作，条件不变时不重建子树。包含其他语句或
副作用的分支请显式拆分成子组件，或使用返回 JSX 的零参读取函数。

- 当编译器确认整个入口只挂载无属性的静态 HTML 树，且子节点只有静态标签、文本和数字时，
  可以把 JSX 与挂载调用替换成来自独立 `/static` 入口的编译器内部函数。
  它们不引入状态调度、事件或列表更新代码。挂载会使用容器所属文档，保留现有内容。
  创建中途失败会移除本次插入的节点，释放函数可以重复调用。业务代码仍使用 `mount`。
- 在使用默认运行时并具名导入 `mount` 的生产入口，编译器按模块选择 JSX 工厂。
  只有生成固定宿主模板的模块才会导入模板工厂。普通计数器无需带上列表行的属性代理。
  只使用普通属性和事件的入口可以省去受控表单的输入法监听、样式和 SVG 属性别名处理。
  含属性展开的模块保留完整实现。不使用布局或副作用 Hook 时，可移除为这些 Hook 排队的代码。
  这些选择共用同一套组件、状态和清理逻辑，不需要应用修改导入。
- 状态按实例隔离，写入同步可见，`Object.is` 相同则跳过。没有订阅、提交回调或需要复查的绑定时，
  写入不会单独安排 DOM 提交。DOM 默认合并到微任务提交。
  `flushSync()` 可在测试中提交等待中的更新。在动态绑定或自动追踪的副作用中读取信号会建立订阅。
- 若子节点直接使用 `useCell` 返回的读取函数，例如 `<output>{read}</output>`，
  其他状态变化时会跳过这个读取函数。复合表达式如 `{() => read() * scale()}` 跟踪求值时读到的信号，
  结果相同则不写入 DOM。
- 手写运行时代码时，动态文本和子树使用零参 getter。原生属性可用 getter 或 `bind(read, deps?)`。
  函数组件接收的绑定属性按需读取，手工写法中请保留 `props.value` 的读取位置，解构产生快照。
  `children` 始终保留惰性子树，经过 Fragment、Provider 或其他组件转发后仍可更新。
  `bind` 的可选 `deps` 返回依赖数组，依赖不变则不重新计算。事件是原生事件。
  当依赖函数只读取状态、Context 或外部存储快照以及常量时，可用 `bind(read, deps, true)`，
  状态来源的版本不变时跳过依赖函数。包含可变对象或命令式读取的依赖函数沿用默认形式。
- 输入控件的动态 `value` 与 `checked` 在提交时和真实控件值对照。同一批次内输入后立即重置仍会恢复控件，
  内容未变时保留焦点与选区。一次性初始值可用 `defaultValue` 与 `defaultChecked`。
- `useEffect(fn)` 首次提交后执行，随后只跟踪回调同步读取的数据。没有响应式读取时只执行一次。
  `useEffect(fn, [])` 固定在挂载时执行一次。两种形式都可返回清理函数，在重跑前或卸载时释放上次资源。
  清理函数应捕获本次获取的资源，例如 `useEffect(() => { const socket = connect(roomId); return () => socket.close() })`。直接在清理里读取状态会得到当时的最新值。
  清理中卸载会取消下一次执行。执行中卸载会立即释放本次返回的资源。一个根的更新失败时，其他根仍会完成本轮提交。
  清理和异步续体中的读取不参与跟踪。未提交的挂载不会启动副作用。非空依赖列表和依赖读取函数会报错。
  `useLayoutEffect` 和 `useBeforeUpdate` 可单独指定依赖。`useRef` 保存非响应式引用。
- 动态列表的同类同 key 子项复用实例和 DOM，重复 key 会报错。分支移除时释放子作用域。
  `memo(Component, equal)` 可用于动态列表，比较两个子项输入快照。比较相等时保留子项的绑定，
  子项内的状态和 Context 仍可更新。比较器应覆盖来自父级的一切动态输入。getter 属性可以用独立的版本值比较。
  `createContext` 与 `useContext` 沿逻辑组件树查找值。`createPortal` 保留逻辑作用域。
  `ErrorBoundary` 的 `fallback(error)` 处理后代挂载与更新错误。事件错误按浏览器原生机制传播。
- `mount(container, child)` 只管理自己添加的节点，返回可重复调用的释放函数。释放会撤销监听、
  清空 ref、执行清理并取消未提交的更新。

## 原生元素与组件类型

`ComponentProps<'button'>` 描述按钮可接收的值、事件和 `ref`，`ComponentProps<typeof Card>` 取得函数组件声明的参数。函数组件按需声明并转交 `ref`。只要公共 HTML 字段可以用 `HTMLAttributes<HTMLDivElement>`，输入框、按钮、链接、图片、文本域、选择框、表单和对话框另有各自的 `*HTMLAttributes`。`SVGAttributes<T>` 描述 SVG 属性，`SVGProps<T>` 还包含元素引用。原生 JSX 属性和 `DOMProps<T>` 支持直接值、读取函数与 `bind`。`data-*` 与 `aria-*` 可以放在转发的属性对象里。`aria-label`、`aria-labelledby`、`aria-describedby` 和 `aria-invalid` 也单独声明，方便属性枚举和文档生成工具识别。

```tsx
import type { ComponentProps, DOMEventHandler, SVGProps } from '@crab-dev/aot-dom'

type ActionProps = Omit<ComponentProps<'button'>, 'type'> & { busy?: boolean }
function Action({ busy, ...props }: ActionProps) {
  return <button {...props} type="button" disabled={busy || props.disabled} />
}

const inspect: DOMEventHandler<HTMLInputElement, Event> = event => {
  console.log(event.currentTarget.value)
}
const icon: SVGProps<SVGSVGElement> = {
  viewBox: '0 0 24 24', strokeWidth: 1.5, 'aria-hidden': true,
}
```

SVG 的展示属性可使用原生写法（如 `stroke-width`）或对应的驼峰写法（如 `strokeWidth`）。`viewBox`、`preserveAspectRatio` 等原生大小写保持不变，`xlinkHref` 和 `xmlSpace` 使用对应命名空间。

事件由浏览器直接派发。`DOMEvent<T, E>` 保留原生事件 `E`，将处理函数执行期间的 `currentTarget` 标为注册监听的元素 `T`。冒泡时 `target` 可能是后代节点。需要捕获阶段时可使用 `onClickCapture` 等属性。组件可通过 `DOMAttributes<T>` 复用事件和子节点声明。所有这些类型都可以用 `import type` 引入，构建后的脚本不会因此增加运行时代码。

## 仓库验证

`yarn workspace @crab-dev/aot-dom test` 在 Wake 的 DOM 环境中运行全部 `test/*.test.mjs` 行为用例。
`yarn workspace @crab-dev/aot-dom typecheck` 单独检查 `test/*.tsx`，类型反例不作为脚本执行。
`node npm/aot-dom/bench/reads.mjs` 通过 V8 Inspector 单独测量一次提交中的读取调用和文本写入，
只用于分析生成代码的执行成本，不参与运行时或发布产物。

在仓库根执行 `node npm/aot-dom/bench/production.mjs target/release/wake`（Windows 追加 `.exe`）。
脚本使用指定的 Wake 二进制执行生产构建，分别测量手写 DOM、静态 TSX、单个计数器、
32 处显式计数器调用、循环创建的 1,000 个实例和应用样例中的待办列表。每次运行将输入、
产物、构建日志和 `sizes.json` 保留在新的 `.tmp/aot-dom/production-*/` 目录。

报告分开列出显式指定源码入口的 `wake build src/entry.tsx` 和使用 HTML 配置的 `wake build`。
样例没有延迟加载的业务代码，因此 `js` 包含启动文件及其立即请求的所有 JS 分块，
`initial` 另计 HTML 和 CSS，单位为字节。Gzip 级别 9，Brotli 质量 11，
各文件独立压缩后求和。文件数不包括构建标记、manifest 和 source map。
比较时应使用相同的入口方式和 Node 版本，分块标识和文件名变化会让压缩结果小幅波动。
报告同时列出产物中可辨识的调度、列表、Hook、事件和属性初始化代码。
若静态页中仍检出这些片段，脚本保存结果后以失败状态退出。没有匹配的片段也不能证明某一功能已完全消除。
这些测量描述浏览器需要加载的文件，不计网络协议头、执行耗时或内存。
