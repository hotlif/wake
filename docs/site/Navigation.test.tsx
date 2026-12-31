import { bind, flushSync, useCell } from "@crab-dev/aot-dom";
import { expect, test } from "@crab-dev/wake/test";
import { render } from "@crab-dev/wake/test/browser";
import type { HeaderProps, NavigationProps } from "@crab-dev/wake/docs";
import { Navigation } from "./Navigation";
import { Header } from "./Header";
import { directoryFor, spaces, spaceFor } from "./spaces";
import { ProductHome } from "./ProductHome";
import { Workflow } from "./home";

function named(selector: "button" | "a", name: string) {
  const match = Array.from(document.querySelectorAll(selector)).find(node =>
    (node.getAttribute("aria-label") ?? node.textContent?.trim()) === name);
  if (!match) throw new Error("Missing " + selector + " " + name);
  return match;
}

function byText(text: string) {
  return Array.from(document.body.querySelectorAll("*")).reverse().find(el => el.textContent?.trim() === text)!;
}

test("交互式导览切换工作流时，示例和命令链接同步更新", async () => {
  const { mouse } = await render(<Workflow><div>src/Counter.tsx</div><div>src/Counter.test.tsx</div><div>wake.config.toml</div></Workflow>);
  for (const [label, file, command, href] of [
    ["开发", "src/Counter.tsx", "npx wake dev .", "/app/dev-server"],
    ["测试", "src/Counter.test.tsx", "npx wake test src/Counter.test.tsx --environment browser", "/testing/dom"],
    ["构建", "wake.config.toml", "npx wake build --outdir dist", "/app/production-build"],
    ["开发", "src/Counter.tsx", "npx wake dev .", "/app/dev-server"],
  ]) {
    const button = named("button", label);
    await mouse.click(button);
    expect(button.getAttribute("aria-pressed")).toBe("true");
    expect(document.querySelectorAll('.wake-switch [aria-pressed="true"]').length).toBe(1);
    expect(document.querySelectorAll(".wake-workflow-example[hidden]").length).toBe(2);
    expect(byText(file).closest("[hidden]")).toBeNull();
    expect(named("a", command).getAttribute("href")).toBe(href);
  }
});

test("首页正文加载前就标记首页，切换路由时同步更新", async () => {
  let navigate: (slug: string) => void;
  function Shell() {
    const [slug, setSlug] = useCell("/");
    navigate = setSlug;
    const route: HeaderProps["route"] = {
      get path() { return slug() + "#section"; },
      get page() {
        return { slug: slug(), title: "Wake", href: "/manual" + slug(), description: "", status: "stable", draft: false, headings: [] };
      },
      navigate: setSlug, href: path => "/manual" + path, focusContent() {},
    };
    return <Header route={route}
      site={{ title: "Wake", description: "", locale: "zh-CN", basePath: "/manual/", homeHref: "/manual/" }}
      theme={{ theme: "system", resolved: "light", setTheme() {} }}
      mobileNavigation={{ open: false, setOpen() {} }}
      search={{ open: false, query: "", results: [], activeIndex: 0, loading: false, error: null, shortcut: "Ctrl K",
        setOpen() {}, setQuery() {}, setActiveIndex() {}, select() {} }} />;
  }
  const { mouse } = await render(<Shell />);
  const home = document.querySelector(".wake-wordmark")!;
  expect(home.getAttribute("aria-current")).toBe("page");
  flushSync(() => navigate("/start/install"));
  expect(home.hasAttribute("aria-current")).toBe(false);
  const products = document.querySelector("#wake-products")!;
  expect(products.querySelector("#wake-products-title")!.textContent).toBe("Crab Dev");
  const entries = Array.from(products.querySelectorAll("a"));
  expect(entries.map(a => a.querySelector("strong")!.textContent)).toEqual([
    "Wake", "AOT DOM", "CSS", "Crab UI", "Wake Test", "Wake Docs",
  ]);
  expect(entries.map(a => a.getAttribute("href"))).toEqual([
    "/manual/", "/manual/aot-dom", "/manual/css", "https://ui.crab-dev.com/", "/manual/test", "/manual/docs",
  ]);
  expect(new Set(entries.map(a => a.querySelector(".wake-mark")!.getAttribute("data-product"))).size).toBe(6);
  expect(products.textContent!.includes("@crab-dev/")).toBe(false);
  expect(products.matches(":popover-open")).toBe(false);
  await mouse.click(named("button", "切换产品"));
  expect(products.matches(":popover-open")).toBe(true);
  const dom = products.querySelector('a[href="/manual/aot-dom"]')!;
  // The site router normally handles internal links at the document level.
  dom.addEventListener("click", event => {
    event.preventDefault();
    navigate(dom.getAttribute("href")!.slice("/manual".length));
  }, { once: true });
  await mouse.click(dom.querySelector("strong")!);
  expect(products.matches(":popover-open")).toBe(false);
  expect(home.textContent).toBe("AOT DOM");
  expect(home.getAttribute("aria-current")).toBe("page");
  expect(dom.getAttribute("aria-current")).toBe("true");
  for (const [slug, label, target] of [
    ["/testing/dom", "指南", "/testing/overview"],
    ["/app/aot-dom-intro", "指南", "/app/aot-dom-intro"],
    ["/reference/css-api", "API", "/reference/css-api"],
    ["/start/dom-benchmark", "性能实测", "/start/dom-benchmark"],
    ["/reference/node-api/docs", "API", "/reference/docs-ui"],
  ]) {
    flushSync(() => navigate(slug));
    expect(home.textContent).toBe(spaceFor(slug).name);
    expect(home.querySelector(".wake-mark")!.getAttribute("data-product")).toBe(spaceFor(slug).id);
    expect(products.querySelectorAll("a[aria-current]").length).toBe(1);
    expect(products.querySelector("a[aria-current] strong")!.textContent).toBe(home.textContent);
    expect(home.getAttribute("href")).toBe("/manual" + spaceFor(slug).home);
    const active = named("a", label);
    expect(active.getAttribute("href")).toBe("/manual" + target);
    expect(active.getAttribute("aria-current")).toBe("true");
    expect(document.querySelectorAll('nav a[aria-current]').length).toBe(1);
  }
  flushSync(() => navigate("/"));
  expect(document.querySelectorAll('nav a[aria-current]').length).toBe(0);
  expect(home.getAttribute("aria-current")).toBe("page");
});

test("产品首页仅展示本空间内容，安装命令使用可安装的包名", async () => {
  for (const space of spaces) {
    await render(<ProductHome product={space.id} />);
    const page = document.querySelector('.product-home[data-space="' + space.id + '"]')!;
    expect(page.querySelector("canvas")).toBeNull();
    const actions = Array.from(page.querySelectorAll(".product-actions a"));
    if (space.id === "wake") {
      expect(actions.map(link => link.getAttribute("href"))).toEqual(["/start/next-steps"]);
    } else {
      expect(actions.length).toBe(2);
    }
    for (const link of Array.from(page.querySelectorAll("a"))) {
      expect(spaceFor(link.getAttribute("href")!).id).toBe(space.id);
    }
    const install = page.querySelector("code")!.textContent!;
    expect(page.querySelector(".product-title")!.textContent).toBe(space.name);
    expect(install).toBe(space.id === "dom" ? "npm i @crab-dev/aot-dom" :
      space.id === "css" ? "npm i @crab-dev/css" : "npm i -D @crab-dev/wake");
  }
});

test("从测试目录打开当前章节，保留原始地址和路由回调", async () => {
  const page = (slug: string, title: string) => ({ slug, title, href: "/manual" + slug });
  let destination = "";
  const props: Pick<NavigationProps, "groups" | "current" | "onNavigate" | "toggleSection" | "route"> = {
    current: "/testing/dom",
    groups: [
      { id: "app", title: "开发应用", pages: [page("/app/dev-server", "开发服务器")], sections: [] },
      { id: "testing", title: "测试与验证", pages: [],
        sections: [{ id: "testing/browser", title: "组件与浏览器测试", active: true, expanded: true,
          pages: [page("/testing/dom", "测试组件"), page("/testing/environments", "选择环境")] }] },
    ],
    route: { path: "/testing/dom", page: null, href: slug => "/manual" + slug, navigate() {}, focusContent() {} },
    onNavigate(slug) { destination = slug; }, toggleSection() {},
  };
  const { mouse } = await render(<Navigation {...props} />);
  expect(Array.from(document.querySelectorAll("a")).find(el => el.textContent === "开发服务器") ?? null).toBeNull();
  for (const { label, slug } of spaceFor(props.current).links) {
    const tab = named("a", label);
    expect(tab.getAttribute("href")).toBe("/manual" + slug);
    expect(tab.hasAttribute("aria-current")).toBe(label === "指南");
  }
  expect(byText("测试组件").getAttribute("aria-current")).toBe("page");
  const target = byText("选择环境");
  expect(target.getAttribute("href")).toBe("/manual/testing/environments");
  await mouse.click(target);
  expect(destination).toBe("/testing/environments");
});

test("展开参考分区后，键盘焦点保留在原分区按钮上", async () => {
  function Directory() {
    const [expanded, setExpanded] = useCell(false);
    const page = (slug: string) => ({ title: slug, slug, href: slug });
    const route = { path: "/reference/overview", page: null, href: (slug: string) => slug, navigate() {}, focusContent() {} };
    return <aside>{bind(() => <Navigation current={route.path} route={route} onNavigate={() => {}}
      toggleSection={() => setExpanded(value => !value)}
      groups={[{
        id: "reference", title: "参考", pages: [page(route.path)],
        sections: [{ id: "reference/cli", title: "命令行", active: false, expanded: expanded(), pages: [page("/reference/cli/dev")] }],
      }]} />, () => [expanded()])}</aside>;
  }
  const { mouse } = await render(<Directory />);
  const button = () => named("button", "命令行");
  for (const expected of ["true", "false"]) {
    button().focus();
    await mouse.click(button());
    expect(button().getAttribute("aria-expanded")).toBe(expected);
    expect(document.activeElement === button()).toBe(true);
  }
});

test("五个站内空间按产品名称展示", () => {
  expect(spaceFor("/").links.map(link => link.label)).toEqual(["指南", "集成", "配置与 API", "性能实测"]);
  expect(spaces.map(space => space.name)).toEqual([
    "Wake", "AOT DOM", "CSS", "Wake Test", "Wake Docs",
  ]);
  for (const space of spaces) {
    expect(spaceFor(space.home).name).toBe(space.name);
    for (const link of space.links) expect(spaceFor(link.slug).name).toBe(space.name);
  }
  for (const [slug, home] of [
    ["/start/tour", "/aot-dom"], ["/styles/overview", "/css"],
    ["/reference/css-api#css", "/css"], ["/reference/cli/test", "/test"],
    ["/reference/node-api/docs", "/docs"], ["/reference/configuration/docs", "/docs"],
  ]) expect(spaceFor(slug).home).toBe(home);
});

test("Wake 侧栏只列当前顶栏下的页面，跨栏目时隐藏空分组", async () => {
  const page = (slug: string) => ({ slug, title: slug, href: "/manual" + slug });
  const groups = [
    { id: "start", title: "开始使用", pages: [page("/start/install")], sections: [
      { id: "start/build", title: "构建与优化", active: true, expanded: true, pages: [page("/app/performance")] },
    ] },
    { id: "integration", title: "集成方式", pages: [page("/integration/node-api")], sections: [] },
    { id: "reference", title: "参考", pages: [page("/reference/overview")], sections: [] },
    { id: "benchmark", title: "性能实测", pages: [page("/start/benchmark")], sections: [] },
  ];
  let navigate: (slug: string) => void;
  function Sidebar() {
    const [slug, setSlug] = useCell("/app/performance");
    navigate = setSlug;
    const route = { get path() { return slug(); }, page: null, href: (path: string) => "/manual" + path, navigate: setSlug, focusContent() {} };
    return <aside>{bind(() => <Navigation current={slug()} groups={groups} route={route}
      onNavigate={setSlug} toggleSection={() => {}} />, () => [slug()])}</aside>;
  }
  await render(<Sidebar />);
  for (const [current, directory] of [
    ["/app/performance", ["/start/install", "/app/performance"]],
    ["/integration/node-api", ["/integration/node-api"]],
    ["/reference/overview", ["/reference/overview"]],
    ["/start/benchmark", ["/start/benchmark"]],
  ] as const) {
    flushSync(() => navigate(current));
    const links = document.querySelectorAll(".wake-nav section a");
    expect(Array.from(links, a => a.getAttribute("href"))).toEqual(directory.map(slug => "/manual" + slug));
    expect(document.querySelectorAll(".wake-nav > section").length).toBe(1);
    expect(document.querySelector('.wake-nav section [aria-current="page"]')?.getAttribute("href")).toBe("/manual" + current);
    expect(document.querySelectorAll(".wake-nav-chapters a").length).toBe(4);
  }
});

test("指南、集成、参考与实测的分页范围彼此独立，子产品保留完整目录", () => {
  expect(directoryFor("/app/performance")).toBe(directoryFor("/start/install"));
  expect(directoryFor("/start/benchmark")).toBe("/start/benchmark");
  expect(directoryFor("/integration/browser-preview")).toBe("/integration/overview");
  expect(directoryFor("/reference/cli/build")).toBe("/reference/overview");
  expect(directoryFor("/reference/configuration/test")).toBe("/test");
  expect(directoryFor("/reference/css-api")).toBe("/css");
  expect(directoryFor("/integration/remote-aot-dom")).toBe("/aot-dom");
  expect(directoryFor("/reference/node-api/docs")).toBe("/docs");
});
