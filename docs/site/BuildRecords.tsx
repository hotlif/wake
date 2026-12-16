import { SampleTable, toMiB, type Tool } from "./Benchmark";
import { frameworks, results } from "./northstar";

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
