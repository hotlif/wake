import { frameworks, results } from "./northstar";
import { domResults } from "./dom-results";

function median(values: number[]) {
  const sorted = [...values].sort((a, b) => a - b);
  const mid = Math.floor(sorted.length / 2);
  return (sorted[mid] + sorted[sorted.length - 1 - mid]) / 2;
}

const toMiB = (bytes: number) => bytes / 2 ** 20;
const buildColumns = (tools: typeof results) => [
  { label: "首次构建", unit: "s", values: tools.map(tool => median(tool.cold) / 1000) },
  { label: "修改后重建", unit: "s", values: tools.map(tool => median(tool.edit) / 1000) },
  { label: "峰值内存", unit: "MiB", values: tools.map(tool => toMiB(median(tool.peakRssBytes.cold))) },
  { label: "JS 体积", unit: "MiB", values: tools.map(tool => toMiB(tool.raw)) },
  { label: "gzip 体积", unit: "MiB", values: tools.map(tool => toMiB(tool.gzip)) },
];

const operations = [
  { key: "create", label: "创建" },
  { key: "replace", label: "全部替换" },
  { key: "update", label: "局部更新" },
  { key: "swap", label: "交换两行" },
  { key: "clear", label: "清空" },
] as const;

const domColumns = operations.map(({ key, label }) => ({
  label, unit: "ms", values: domResults.map(row => median(row[key])),
}));

export function Benchmark() {
  const next = frameworks.map(tool => ({ ...tool, name: "Next.js + " + tool.name }));
  return <Comparison label="构建性能对比" category="构建器" digits={2} groups={[
    { label: "独立打包", tools: results, columns: buildColumns(results) },
    { label: "Next.js 框架构建", tools: next, columns: buildColumns(next) },
  ]} />;
}

export function DomBenchmark() {
  return <Comparison label="框架交互性能对比" category="框架" groups={[{ tools: domResults, columns: domColumns }]} digits={2} />;
}

export function DomScriptBenchmark() {
  const columns = operations.map(({ key, label }) => ({
    label, unit: "ms", values: domResults.map(row => row.script[key]),
  }));
  return <Comparison label="框架脚本耗时对比" category="框架" groups={[{ tools: domResults, columns }]} digits={2} />;
}

type Tool = { name: string; version: string };

type ComparisonGroup = { label?: string; tools: Tool[]; columns: ReturnType<typeof buildColumns> };

function Comparison({ label, category, groups, digits }: {
  label: string; category: string; groups: ComparisonGroup[]; digits: number;
}) {
  return <div className="wake-benchmark">
    <table aria-label={label}>
      <thead>
        <tr>
          <th scope="col">{category}</th>
          {groups[0].columns.map(column => <th key={column.label} scope="col">
            <span>{column.label}</span> <small>({column.unit})</small>
          </th>)}
        </tr>
      </thead>
      {groups.map(({ label: group, tools, columns }) => {
        const minima = columns.map(column => Math.min(...column.values));
        return <tbody key={group ?? label} aria-label={group}>
          {tools.map((tool, i) => <tr key={tool.name}>
            <th scope="row" aria-label={`${tool.name} ${tool.version}`}>{tool.name}<small>{tool.version}</small></th>
            {columns.map(({ label, values }, j) => {
              const value = values[i].toFixed(digits);
              return <td key={label}>{values[i] === minima[j] ? <strong>{value}</strong> : value}</td>;
            })}
          </tr>)}
        </tbody>;
      })}
    </table>
  </div>;
}

type RecordsProps = { tools?: typeof frameworks; prefix?: string };

export function FrameworkBenchmark() {
  return <>
    <BenchmarkTimes tools={frameworks} prefix="Next.js " />
    <BenchmarkMemory tools={frameworks} prefix="Next.js " />
    <BenchmarkSizes tools={frameworks} prefix="Next.js " />
  </>;
}

export function BenchmarkTimes({ tools = results, prefix = "" }: RecordsProps) {
  return <RoundTables tools={tools} prefix={prefix} suffix="（ms）" />;
}

export function BenchmarkMemory({ tools = results, prefix = "" }: RecordsProps) {
  const memory = tools.map(({ name, version, peakRssBytes }) => ({
    name, version, cold: peakRssBytes.cold.map(toMiB), edit: peakRssBytes.edit.map(toMiB),
  }));
  return <RoundTables tools={memory} prefix={prefix} suffix="峰值内存（MiB）" />;
}

function RoundTables({ tools, prefix = "", suffix }: {
  tools: (Tool & { cold: number[]; edit: number[] })[]; prefix?: string; suffix: string;
}) {
  return <>{(["cold", "edit"] as const).map(phase => {
    const label = prefix + (phase === "cold" ? "首次构建" : "修改后重建") + suffix;
    return <SampleTable key={phase} label={label} category="构建器"
      rows={tools.map(tool => ({ name: tool.name, version: prefix + tool.version, samples: tool[phase] }))} />;
  })}</>;
}

export function DomBenchmarkTimes() {
  return <>{operations.map(({ key, label }) =>
    <SampleTable key={key} label={label + "（ms）"} category="框架" digits={2}
      rows={domResults.map(row => ({ name: row.name, version: row.version, samples: row[key] }))} />
  )}</>;
}

function SampleTable({ label, category, rows, digits = 1 }: {
  label: string; category: string; rows: (Tool & { samples: number[] })[]; digits?: number;
}) {
  const showMedian = rows[0].samples.length > 1;
  return <div className="table-scroll wake-records">
    <table aria-label={label}>
      <caption>{label}</caption>
      <thead><tr>
        <th scope="col">{category}</th>{showMedian && <th scope="col">中位数</th>}
        {rows[0].samples.map((_, i) => <th key={i} scope="col">第 {i + 1} 轮</th>)}
      </tr></thead>
      <tbody>{rows.map(row => <tr key={row.name}>
        <th scope="row">{row.name} <span>{row.version}</span></th>
        {showMedian && <td className="wake-median">{median(row.samples).toFixed(digits)}</td>}
        {row.samples.map((value, i) => <td key={i}>{value.toFixed(1)}</td>)}
      </tr>)}</tbody>
    </table>
  </div>;
}

export function BenchmarkSizes({ tools = results, prefix = "" }: RecordsProps) {
  return <div className="table-scroll wake-records">
    <table aria-label={prefix + "首次构建产物大小，单位 KiB"}>
      <thead><tr>
        <th scope="col">构建器</th><th scope="col">JS</th><th scope="col">gzip-9</th><th scope="col">Brotli-11</th>
      </tr></thead>
      <tbody>{tools.map(tool => <tr key={tool.name}>
        <th scope="row">{tool.name}</th>
        <td>{(tool.raw / 1024).toFixed(1)}</td>
        <td>{(tool.gzip / 1024).toFixed(1)}</td>
        <td>{(tool.brotli / 1024).toFixed(1)}</td>
      </tr>)}</tbody>
    </table>
  </div>;
}
