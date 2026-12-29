import { bind, useCell, type DOMChild } from "@crab-dev/aot-dom";
import { ArrowRight, WakeMark } from "./brand";
import { Counter } from "./Counter";
import { FeatureIcon, type FeatureIconName } from "./components";

const workflows = [
  { label: "开发", command: "npx wake dev .", href: "/app/dev-server" },
  { label: "测试", command: "npx wake test src/Counter.test.tsx --environment browser", href: "/testing/dom" },
  { label: "构建", command: "npx wake build --outdir dist", href: "/app/production-build" },
];

function Waves() {
  return <svg className="wake-waves" viewBox="0 0 1440 620" preserveAspectRatio="none" fill="none" stroke="currentColor" aria-hidden="true">
    {Array.from({ length: 37 }, (_, i) =>
      <path key={i} d={`M-40 ${532 + i * 4} C320 ${740 - i * 4}, 490 ${458 + i * 7}, 770 ${520 - i * 6} S1170 ${595 - i * 11}, 1490 ${80 + i * 8}`} />)}
  </svg>;
}

function Highlights() {
  const features = [
    { title: "Rust 原生编译", description: "从 TypeScript、JSX 到优化后的 JavaScript。", href: "/app/production-build", path: "M12 2 2 7l10 5 10-5-10-5ZM2 12l10 5 10-5M2 17l10 5 10-5" },
    { title: "增量构建", description: "复用未变更的模块，缩短每次修改后的等待。", href: "/app/performance", path: "m14 2-11 12h8l-1 8 11-13h-8l1-7Z" },
    { title: "AOT DOM", description: "编译时分析组件，运行时直接更新 DOM。", href: "/app/aot-dom-intro", path: "m12 2 9 5v10l-9 5-9-5V7l9-5ZM3 7l9 5 9-5M12 12v10M7.5 4.5l9 5" },
  ];
  return <div className="wake-highlights">
    {features.map(item => <a key={item.title} href={item.href}>
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.65" strokeLinejoin="round" strokeLinecap="round" aria-hidden="true"><path d={item.path} /></svg>
      <strong>{item.title}<ArrowRight /></strong>
      <span>{item.description}</span>
    </a>)}
  </div>;
}

export function HomeLead({ children }: { children: readonly [DOMChild, DOMChild, DOMChild] }) {
  const [current, select] = useCell(0);
  return <><section className="wake-hero">
    <Waves />
    <div className="wake-hero-copy">
      <span className="wake-kicker">Rust 驱动</span>
      <div className="wake-title" aria-hidden="true">Wake</div>
      <p className="wake-tagline">一体化前端开发工具链</p>
      <p className="wake-summary">用 TypeScript 和 AOT DOM 构建 Web 应用。开发、测试、打包，一套工具完成。</p>
      <div className="wake-actions">
        <a className="wake-button wake-button-primary" href="/start/install">快速开始 <ArrowRight /></a>
        <a className="wake-button" href="/start/next-steps">阅读文档</a>
      </div>
      <div className="wake-shortcuts">
        <a href="/app/project-structure">示例项目</a>
        <a href="/start/existing-project">接入已有项目</a>
        <a href="/start/benchmark">性能实测</a>
      </div>
    </div>
    <div className="wake-workflow" role="group" aria-label="工作流示例">
      <span className="wake-example-label" aria-hidden="true"><i /><i /><i /></span>
      <div className="wake-switch">
        {workflows.map(({ label }, index) =>
          <button key={label} type="button" aria-pressed={bind(() => current() === index)}
            onClick={() => select(index)}>{label}</button>)}
      </div>
      {workflows.map(({ label, command, href }, index) =>
        <div key={label} className="wake-workflow-example" hidden={bind(() => current() !== index)}>
          {children[index]}
          <a className="wake-command" href={href} aria-label={command} title={label + "指南"}>
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
              <path d="m4 6 6 6-6 6m9 0h7" />
            </svg>
            {command}<ArrowRight />
          </a>
        </div>)}
    </div>
  </section><Highlights /></>;
}

export function Topic({ icon, title, children }: { icon: FeatureIconName; title: string; children: DOMChild }) {
  return <div className="wake-topic">
    <strong><FeatureIcon name={icon} />{title}</strong>
    <div>{children}</div>
  </div>;
}

export function CounterPreview({ Example = Counter }: { Example?: typeof Counter }) {
  const [revision, restart] = useCell(0);
  return <div className="wake-sample">
    <div className="wake-sample-bar">
      <span>实时预览</span>
      <button type="button" title="重置示例" aria-label="重置示例" onClick={() => restart(n => n + 1)}>
        <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="M3 4v6h6M3.5 10a8.5 8.5 0 1 1 1.6 7.2" />
        </svg>
      </button>
    </div>
    <div className="wake-sample-body">{bind(() => <Example key={revision()} />, () => [revision()])}</div>
  </div>;
}

export function LearnLink({ href, children }: { href: string; children: DOMChild }) {
  return <a className="wake-learn" href={href}>{children}<ArrowRight /></a>;
}

export function HandbookFooter() {
  return <footer className="wake-footer">
    <a href="/" className="wake-wordmark"><WakeMark />Wake</a>
    <nav aria-label="更多文档">
      <a href="/start/next-steps">文档导览</a>
      <a href="/styles/overview">组件样式</a>
      <a href="/integration/remote-components">远程组件</a>
      <a href="/wake-docs/overview">Wake Docs</a>
      <a href="/integration/node-api">Node.js API</a>
      <a href="/start/support">支持范围</a>
      <a href="https://github.com/hotlif/wake">GitHub</a>
    </nav>
  </footer>;
}
