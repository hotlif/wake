export type SpaceId = "wake" | "dom" | "css" | "test" | "docs";

export interface Space {
  id: SpaceId;
  name: string;
  home: string;
  description: string;
  routes?: RegExp;
  links: { label: string; slug: string }[];
}

const crabUI = {
  id: "ui", name: "Crab UI", description: "UI 组件库", home: "https://ui.crab-dev.com/",
} as const;

export const products: (Space | typeof crabUI)[] = [
  {
    id: "wake", name: "Wake", home: "/", description: "前端构建工具",
    links: [
      { label: "指南", slug: "/start/next-steps" },
      { label: "集成", slug: "/integration/overview" },
      { label: "配置与 API", slug: "/reference/overview" },
      { label: "性能实测", slug: "/start/benchmark" },
    ],
  },
  {
    routes: /^\/(app\/(aot-dom|project-structure)|start\/(create-aot-dom-app|dom-benchmark|tour)|integration\/remote-aot-dom)/,
    id: "dom", name: "AOT DOM", home: "/aot-dom", description: "编译式 UI 框架",
    links: [
      { label: "指南", slug: "/app/aot-dom-intro" },
      { label: "组件 API", slug: "/app/aot-dom-api" },
      { label: "编译演示", slug: "/start/tour" },
      { label: "性能实测", slug: "/start/dom-benchmark" },
    ],
  },
  {
    routes: /^\/(styles\/|reference\/css-api)/,
    id: "css", name: "CSS", home: "/css", description: "编译时样式",
    links: [
      { label: "指南", slug: "/styles/overview" },
      { label: "动态样式", slug: "/styles/dynamic-values" },
      { label: "API", slug: "/reference/css-api" },
    ],
  },
  crabUI,
  {
    routes: /^\/(testing\/|reference\/(test-api|(node-api|configuration|cli)\/test$))/,
    id: "test", name: "Wake Test", home: "/test", description: "测试运行器",
    links: [
      { label: "指南", slug: "/testing/overview" },
      { label: "配置", slug: "/reference/configuration/test" },
      { label: "API", slug: "/reference/test-api" },
    ],
  },
  {
    routes: /^\/(wake-docs\/|reference\/(docs-ui|(node-api|configuration|cli)\/docs$))/,
    id: "docs", name: "Wake Docs", home: "/docs", description: "技术文档生成器",
    links: [
      { label: "指南", slug: "/wake-docs/overview" },
      { label: "主题与界面", slug: "/wake-docs/theming" },
      { label: "配置", slug: "/reference/configuration/docs" },
      { label: "API", slug: "/reference/docs-ui" },
    ],
  },
];

// Only local products participate in routing, search and pagination.
export const spaces = products.filter((item): item is Space => item.id !== "ui");

// Keep published URLs, including reference pages previously grouped by command type.
export function spaceFor(slug: string) {
  const path = slug.split("#")[0].replace(/\/$/, "") || "/";
  return spaces.find(space => space.home === path || space.routes?.test(path)) ?? spaces[0];
}

export function activeLink(space: Space, slug: string) {
  if (slug === space.home) return;
  const target = space.links.find(link => link.slug === slug);
  if (target) return target.slug;
  if (slug.startsWith("/integration/") && space.id === "wake") return "/integration/overview";
  if (slug.startsWith("/reference/")) {
    if (space.id === "test") return "/reference/test-api";
    if (space.id === "docs") return "/reference/docs-ui";
    return "/reference/overview";
  }
  if (slug === "/app/aot-dom" || slug === "/app/aot-dom-scope") return "/app/aot-dom-api";
  if (slug === "/testing/configuration") return "/reference/configuration/test";
  if (slug.startsWith("/wake-docs/ui") || slug === "/wake-docs/crab-ui") return "/wake-docs/theming";
  if (slug === "/styles/animation") return "/styles/dynamic-values";
  return space.links[0].slug;
}

// Wake has separate guide, integration, reference and benchmark directories.
// The smaller products keep one directory each, including their API pages.
export function directoryFor(slug: string) {
  const space = spaceFor(slug);
  if (space.id !== "wake") return space.home;
  return activeLink(space, slug) ?? space.links[0].slug;
}
