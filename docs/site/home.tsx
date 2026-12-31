import { bind, useCell, type DOMChild } from "@crab-dev/aot-dom";
import { ArrowRight } from "./brand";
import { Counter } from "./Counter";

const workflows = [
  { label: "开发", command: "npx wake dev .", href: "/app/dev-server" },
  { label: "测试", command: "npx wake test src/Counter.test.tsx --environment browser", href: "/testing/dom" },
  { label: "构建", command: "npx wake build --outdir dist", href: "/app/production-build" },
];

export function Workflow({ children }: { children: readonly [DOMChild, DOMChild, DOMChild] }) {
  const [current, select] = useCell(0);
  return <div className="wake-workflow" role="group" aria-label="工作流示例">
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
