import { expect, test } from "@crab-dev/wake/test";
import { render } from "@crab-dev/wake/test/browser";
import { Benchmark, DomBenchmark } from "./Benchmark";
import { BenchmarkMemory, BenchmarkSizes, BenchmarkTimes, FrameworkBenchmark } from "./BuildRecords";
import { DomBenchmarkTimes, DomScriptBenchmark } from "./DomRecords";
import { domResults } from "./dom-results";
import { frameworks, results } from "./northstar";

test("构建基准汇总表列出十款构建器和两个 Next.js 入口，各组独立标出最低值", async () => {
  const { container } = await render(<Benchmark />);
  const table = document.querySelector(`table[aria-label="${"构建性能对比"}"]`)!;
  expect(container.querySelector("svg")).toBeNull();
  expect(container.querySelector("button")).toBeNull();
  const headers = table.querySelectorAll("thead th");
  expect(headers.length).toBe(6);
  ["构建器", "首次构建", "修改后重建", "峰值内存", "JS 体积", "gzip 体积"].forEach((label, i) => {
    expect(headers[i].textContent).toContain(label);
    if (i) expect(headers[i].textContent).toContain(i < 3 ? "(s)" : "(MiB)");
  });

  const median = (values: number[]) => {
    expect(values.length).toBe(6);
    const sorted = [...values].sort((a, b) => a - b);
    return (sorted[2] + sorted[3]) / 2;
  };
  const rows = table.querySelectorAll("tbody tr");
  expect(rows.length).toBe(12);
  const groups = table.querySelectorAll("tbody");
  expect(groups.length).toBe(2);
  const names = ["Wake", "esbuild", "Bun", "Rolldown", "Vite", "Rspack", "Rsbuild", "Parcel", "Rollup", "webpack"];
  expect(results.map(tool => tool.name).sort()).toEqual(names.sort());
  expect(frameworks.map(tool => tool.name)).toEqual(["webpack", "Turbopack"]);
  for (const [group, tools] of [results, frameworks].entries()) {
    const data = tools.map(tool => [
      median(tool.cold) / 1000, median(tool.edit) / 1000, [...tool.peakRssBytes.cold].sort((a, b) => a - b)[1] / 2 ** 20,
      tool.raw / 2 ** 20, tool.gzip / 2 ** 20,
    ]);
    const groupRows = groups[group].querySelectorAll("tr");
    expect(groupRows.length).toBe(tools.length);
    tools.forEach((tool, i) => {
      const name = groupRows[i].querySelector('th[scope="row"]')!;
      expect(name.textContent).toBe((group ? "Next.js + " : "") + tool.name + tool.version);
      const cells = groupRows[i].querySelectorAll("td");
      expect(cells.length).toBe(5);
      data[i].forEach((value, j) => {
        expect(cells[j].textContent).toBe(value.toFixed(2));
        const min = Math.min(...data.map(row => row[j]));
        expect(Boolean(cells[j].querySelector("strong"))).toBe(value === min);
      });
    });
  }
});

test("详情页单独比较脚本中位数，交互汇总按点击到提交的总耗时排名", async () => {
  await render(<><DomBenchmark /><DomScriptBenchmark /></>);
  const total = document.querySelector(`table[aria-label="${"框架交互性能对比"}"]`)!;
  const script = document.querySelector(`table[aria-label="${"框架脚本耗时对比"}"]`)!;
  const rows = script.querySelectorAll("tbody tr");
  expect(rows.length).toBe(domResults.length);
  expect(script.querySelector("thead")!.textContent).toBe(total.querySelector("thead")!.textContent);
  const operations = ["create", "replace", "update", "swap", "clear"] as const;
  domResults.forEach((row, i) => {
    expect(rows[i].querySelector("th")!.textContent).toBe(row.name + row.version);
    const cells = rows[i].querySelectorAll("td");
    operations.forEach((key, j) => {
      const value = row.script[key];
      expect(cells[j].textContent).toBe(value.toFixed(2));
      expect(Boolean(cells[j].querySelector("strong"))).toBe(value === Math.min(...domResults.map(r => r.script[key])));
    });
  });
});

test("交互汇总中七个实现的耗时与十四次测量一致", async () => {
  await render(<><DomBenchmark /><DomBenchmarkTimes /></>);
  const table = document.querySelector(`table[aria-label="${"框架交互性能对比"}"]`)!;
  const headings = table.querySelectorAll('thead th[scope="col"]');
  const labels = ["创建", "全部替换", "局部更新", "交换两行", "清空"];
  expect(headings.length).toBe(labels.length + 1);
  expect(headings[0].textContent).toBe("框架");
  const rows = table.querySelectorAll("tbody tr");
  const names = ["AOT DOM", "React", "Vue 3", "Vue Vapor Mode", "Angular", "Svelte", "Solid"];
  expect(rows.length).toBe(names.length);
  labels.forEach((label, j) => {
    expect(headings[j + 1].textContent).toContain(label);
    expect(headings[j + 1].textContent).toContain("ms");
    const detail = document.querySelector(`table[aria-label="${label + "（ms）"}"]`)!.querySelectorAll("tbody tr");
    expect(detail.length).toBe(domResults.length);
    const medians = names.map((name, i) => {
      const header = rows[i].querySelector('th[scope="row"]')!;
      const version = header.querySelector("small")!.textContent!;
      expect(version.length > 0).toBe(true);
      expect(header.textContent).toBe(name + version);
      if (name === "Vue Vapor Mode") expect(version).toBe("3.6.0-rc.5");
      const row = detail[domResults.findIndex(tool => tool.name === name)];
      expect(row.querySelector("th")!.textContent).toContain(name);
      expect(row.querySelector("th")!.textContent).toContain(version);
      const cells = row.querySelectorAll("td");
      expect(cells.length).toBe(15);
      const sorted = Array.from(cells).slice(1).map(cell => Number(cell.textContent)).sort((a, b) => a - b);
      expect(sorted.every(ms => Number.isFinite(ms) && ms > 0)).toBe(true);
      const median = (sorted[6] + sorted[7]) / 2;
      expect(cells[0].textContent).toBe(median.toFixed(2));
      return median;
    });
    medians.forEach((ms, i) => {
      const cell = rows[i].querySelectorAll("td")[j];
      expect(cell.textContent).toBe(ms.toFixed(2));
      expect(Boolean(cell.querySelector("strong"))).toBe(ms === Math.min(...medians));
    });
  });
});

test("详情页列出两种 Next.js 构建的逐轮耗时、峰值内存和体积", async () => {
  await render(<FrameworkBenchmark />);
  for (const phase of ["cold", "edit"] as const) {
    const label = phase === "cold" ? "首次构建" : "修改后重建";
    const table = document.querySelector(`table[aria-label="${"Next.js " + label + "峰值内存（MiB）"}"]`)!;
    const rows = table.querySelectorAll("tbody tr");
    expect(rows.length).toBe(2);
    frameworks.forEach((tool, i) => {
      const peaks = tool.peakRssBytes[phase];
      expect(peaks.length).toBe(3);
      const cells = rows[i].querySelectorAll("td");
      const median = [...peaks].sort((a, b) => a - b)[1];
      [median, ...peaks].forEach((bytes, j) => expect(cells[j].textContent).toBe((bytes / 2 ** 20).toFixed(1)));
    });
  }
  for (const label of ["首次构建（ms）", "修改后重建（ms）", "首次构建产物大小，单位 KiB"]) {
    const table = document.querySelector(`table[aria-label="${"Next.js " + label}"]`)!;
    const rows = table.querySelectorAll("tbody tr");
    expect(rows.length).toBe(2);
    expect(rows[0].textContent).toContain("webpack");
    expect(rows[1].textContent).toContain("Turbopack");
    if (label.endsWith("（ms）")) {
      const phase = label.startsWith("首次") ? "cold" : "edit";
      const count = frameworks[0][phase].length;
      expect(table.querySelector("thead")!.textContent!.includes("中位数")).toBe(count > 1);
      frameworks.forEach((tool, i) => {
        const cells = rows[i].querySelectorAll("td");
        const offset = count === 1 ? 0 : 1;
        expect(cells.length).toBe(count + offset);
        tool[phase].forEach((ms, j) => expect(cells[j + offset].textContent).toBe(ms.toFixed(1)));
      });
    }
  }
});

test("基准页按构建阶段展示三轮峰值内存及中位数，单位为 MiB", async () => {
  await render(<BenchmarkMemory />);
  for (const phase of ["cold", "edit"] as const) {
    const name = phase === "cold" ? "首次构建" : "修改后重建";
    const table = document.querySelector(`table[aria-label="${name + "峰值内存（MiB）"}"]`)!;
    const rows = table.querySelectorAll("tbody tr");
    expect(rows.length).toBe(results.length);
    results.forEach((tool, i) => {
      const peaks = tool.peakRssBytes[phase];
      expect(peaks.length).toBe(3);
      const cells = rows[i].querySelectorAll("td");
      expect(cells.length).toBe(4);
      const middle = [...peaks].sort((a, b) => a - b)[1];
      [middle, ...peaks].forEach((bytes, j) => {
        expect(cells[j].textContent).toBe((bytes / 2 ** 20).toFixed(1));
      });
    });
  }
});

test("基准页逐行列出每款工具的版本、中位数、六轮原始耗时和三种体积", async () => {
  await render(<><BenchmarkTimes /><BenchmarkSizes /></>);
  for (const phase of ["cold", "edit"] as const) {
    const name = phase === "cold" ? "首次构建" : "修改后重建";
    const table = document.querySelector(`table[aria-label="${name + "（ms）"}"]`)!;
    const rows = table.querySelectorAll("tbody tr");
    expect(rows.length).toBe(results.length);
    results.forEach((tool, i) => {
      const title = rows[i].querySelector('th[scope="row"]')!;
      expect(title.textContent).toContain(tool.name);
      expect(title.textContent).toContain(tool.version);
      const cells = rows[i].querySelectorAll("td");
      const sorted = [...tool[phase]].sort((a, b) => a - b);
      const values = [(sorted[2] + sorted[3]) / 2, ...tool[phase]];
      expect(cells.length).toBe(7);
      values.forEach((value, j) => expect(cells[j].textContent).toBe(value.toFixed(1)));
    });
  }
  const sizes = document.querySelector(`table[aria-label="${"首次构建产物大小，单位 KiB"}"]`)!;
  const rows = sizes.querySelectorAll("tbody tr");
  expect(rows.length).toBe(results.length);
  results.forEach((tool, i) => {
    const cells = rows[i].querySelectorAll("td");
    [tool.raw, tool.gzip, tool.brotli].forEach((bytes, j) => {
      expect(cells[j].textContent).toBe((bytes / 1024).toFixed(1));
    });
  });
});
