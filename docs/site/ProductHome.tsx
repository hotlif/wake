import { bind, useCell, useEffect } from "@crab-dev/aot-dom";
import { ArrowRight, ProductMark } from "./brand";
import { spaces, type SpaceId } from "./spaces";

interface Landing {
  install: string;
  headline: string;
  summary: string;
  primary: [string, string];
  secondary?: [string, string];
  topics: [string, string, string][];
}

const landings: Record<SpaceId, Landing> = {
  wake: {
    install: "npm i -D @crab-dev/wake",
    headline: "面向 JavaScript 和 TypeScript 的构建工具",
    summary: "Rust 编译引擎按依赖调度任务，修改代码时复用未变更的编译结果。",
    primary: ["快速开始", "/start/next-steps"],
    topics: [
      ["本地开发", "保存后优先热替换，无法安全替换时由 Live Reload 刷新整页。", "/app/dev-server"],
      ["生产构建", "从入口生成脚本、样式和按需加载的分包。", "/app/production-build"],
      ["性能实测", "对照冷构建、增量构建和产物体积，查看复现命令。", "/start/benchmark"],
    ],
  },
  dom: {
    install: "npm i @crab-dev/aot-dom",
    headline: "将 TSX 编译为直接的 DOM 更新",
    summary: "用组件描述界面。编译器识别状态读取和绑定位置，状态变化时只更新相关节点。",
    primary: ["创建应用", "/start/create-aot-dom-app"], secondary: ["编译演示", "/start/tour"],
    topics: [
      ["组件与状态", "从一个计数器开始，理解组件执行和状态读取。", "/app/aot-dom-intro"],
      ["组件 API", "查阅属性绑定、列表、提交时序与生命周期。", "/app/aot-dom-api"],
      ["交互实测", "查看千行和万行表格的更新耗时。", "/start/dom-benchmark"],
    ],
  },
  css: {
    install: "npm i @crab-dev/css",
    headline: "在 TypeScript 中定义可提取的样式",
    summary: "构建时生成类名并提取静态样式。用 CSS 变量保留运行时才确定的颜色和尺寸。",
    primary: ["样式指南", "/styles/overview"], secondary: ["查阅 API", "/reference/css-api"],
    topics: [
      ["局部样式", "为组件生成独立类名，避免选择器互相覆盖。", "/styles/local-styles"],
      ["变量与动态值", "声明变量、设置默认值，再按实例覆盖。", "/styles/dynamic-values"],
      ["静态提取边界", "区分构建时能求值的表达式与运行时输入。", "/styles/static-boundary"],
    ],
  },
  test: {
    install: "npm i -D @crab-dev/wake",
    headline: "从函数断言到浏览器交互",
    summary: "在 V8 中测试函数，在 Chrome for Testing 中验证组件交互、布局与截图。",
    primary: ["编写第一个测试", "/testing/first-test"], secondary: ["查阅 API", "/reference/test-api"],
    topics: [
      ["选择环境", "根据用例需要的浏览器能力选择运行环境。", "/testing/environments"],
      ["交互测试", "渲染组件、模拟输入，并检查界面反馈。", "/testing/dom"],
      ["持续集成", "在流水线中运行测试，保留失败信息。", "/testing/ci"],
    ],
  },
  docs: {
    install: "npm i -D @crab-dev/wake",
    headline: "把技术文档和交互示例放在一起",
    summary: "用 Markdown 与 MDX 组织指南和 API 参考，在正文里运行示例，构建可独立部署的静态站点。",
    primary: ["创建文档站", "/wake-docs/create-site"], secondary: ["定制界面", "/wake-docs/ui"],
    topics: [
      ["页面与导航", "通过目录和导航清单组织文档层级。", "/wake-docs/pages-and-navigation"],
      ["交互示例", "在文档中嵌入可运行的组件和示例源码。", "/wake-docs/demos"],
      ["构建与部署", "检查站点路径和资源，发布静态文件。", "/wake-docs/deployment"],
    ],
  },
};

function Install({ command }: { command: string }) {
  const [status, setStatus] = useCell("");
  let timer: ReturnType<typeof setTimeout>;
  useEffect(() => () => clearTimeout(timer), []);
  async function copy() {
    try {
      await navigator.clipboard.writeText(command);
      setStatus("已复制");
    } catch {
      setStatus("请手动复制");
    }
    clearTimeout(timer);
    timer = setTimeout(() => setStatus(""), 2200);
  }
  return <div className="product-install">
    <span aria-hidden="true">$</span><code>{command}</code>
    <button type="button" aria-label="复制安装命令" title="复制安装命令" onClick={copy}>
      <svg viewBox="0 0 24 24" aria-hidden="true">
        <rect x="8" y="8" width="12" height="13" rx="2"/><path d="M15 5V3H3v12h2"/>
      </svg>
    </button>
    <small role="status">{bind(status)}</small>
  </div>;
}

// Each strand follows a different cubic curve so the ribbon twists near the edges.
function Streams() {
  return <svg className="product-streams" viewBox="0 0 1440 520" preserveAspectRatio="none" aria-hidden="true">
    {Array.from({length: 36}, (_, i) => {
      const t = i / 35;
      return <path key={i} fill="none" stroke="currentColor" strokeWidth=".9"
        d={`M-20 ${125+230*t} C${190+85*t} ${40-90*t} 292 ${488-140*t} 590 340 S1010 ${165-135*t} 1160 ${252-95*t} S1360 ${260+205*t} 1470 ${88+220*t}`}/>;
    })}
  </svg>;
}

const drawings = [
  "M3 6h26v20H3zM3 11h26M9 15l4 4-4 4m7 0h6",
  "M16 2 3 9l13 7 13-7-13-7ZM3 16l13 7 13-7M3 23l13 7 13-7",
  "M3 25a14 14 0 1 1 26 0H3Zm13-6 7-8M7 18h1m8-10v1m8 9h1",
];

export function ProductHome({ product }: { product: SpaceId }) {
  const space = spaces.find(item => item.id === product)!;
  const page = landings[product];
  return <div className="product-home" data-space={product}>
    <section className="product-hero">
      <Streams />
      <ProductMark id={product} />
      <div className="product-title">{space.name}</div>
      <div className="product-headline" role="heading" aria-level="2">{page.headline}</div>
      <p>{page.summary}</p>
      <div className="product-actions">
        <a href={page.primary[1]}>{page.primary[0]}<ArrowRight /></a>
        {page.secondary && <a href={page.secondary[1]}>{page.secondary[0]}</a>}
      </div>
      <Install command={page.install} />
    </section>
    <nav className="product-topics" aria-label={space.name + " 专题"}>
      {page.topics.map(([title, description, href], index) =>
        <a key={href} href={href}>
          <svg viewBox="0 0 32 32" aria-hidden="true"><path d={drawings[index]}/></svg>
          <strong>{title}<ArrowRight /></strong>
          <span>{description}</span>
        </a>)}
    </nav>
  </div>;
}
