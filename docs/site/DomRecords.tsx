import { Comparison, operations, SampleTable } from "./Benchmark";
import { domResults } from "./dom-results";

export function DomScriptBenchmark() {
  const columns = operations.map(({ key, label }) => ({
    label, unit: "ms", values: domResults.map(row => row.script[key]),
  }));
  return <Comparison label="框架脚本耗时对比" category="框架" groups={[{ tools: domResults, columns }]} digits={2} />;
}

export function DomBenchmarkTimes() {
  return <>{operations.map(({ key, label }) =>
    <SampleTable key={key} label={label + "（ms）"} category="框架" digits={2}
      rows={domResults.map(row => ({ name: row.name, version: row.version, samples: row[key] }))} />
  )}</>;
}
