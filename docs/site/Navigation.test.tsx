import { bind, flushSync, useCell } from "@crab-dev/aot-dom";
import { expect, test } from "@crab-dev/wake/test";
import { render, screen, userEvent } from "@crab-dev/wake/test/dom";
import type { HeaderProps, NavigationProps } from "@crab-dev/wake/docs";
import { Navigation, chapterFor, chapters } from "./Navigation";
import ui from "./ui";
import { HomeLead } from "./home";

test("首页切换工作流时，示例和命令链接同步更新", async () => {
  await render(<HomeLead><div>src/Counter.tsx</div><div>src/Counter.test.tsx</div><div>wake.config.toml</div></HomeLead>);
  const user = userEvent.setup();
  for (const [label, file, command, href] of [
    ["开发", "src/Counter.tsx", "npx wake dev .", "/app/dev-server"],
    ["测试", "src/Counter.test.tsx", "npx wake test src/Counter.test.tsx --environment dom", "/testing/dom"],
    ["构建", "wake.config.toml", "npx wake build --outdir dist", "/app/production-build"],
    ["开发", "src/Counter.tsx", "npx wake dev .", "/app/dev-server"],
  ]) {
    const button = screen.getByRole("button", { name: label });
    await user.click(button);
    expect(button.getAttribute("aria-pressed")).toBe("true");
    expect(document.querySelectorAll('.wake-switch [aria-pressed="true"]').length).toBe(1);
    expect(document.querySelectorAll(".wake-workflow-example[hidden]").length).toBe(2);
    expect(screen.getByText(file).closest("[hidden]")).toBeNull();
    expect(screen.getByRole("link", { name: command }).getAttribute("href")).toBe(href);
  }
});

test("首页正文加载前就标记首页，切换路由时同步更新", async () => {
  const { Header } = ui;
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
  await render(<Shell />);
  const home = screen.getByRole("link", { name: "Wake" });
  expect(home.getAttribute("aria-current")).toBe("page");
  flushSync(() => navigate("/start/install"));
  expect(home.hasAttribute("aria-current")).toBe(false);
  for (const { label, slug } of chapters) {
    flushSync(() => navigate(slug));
    const active = screen.getByRole("link", { name: label });
    expect(active.getAttribute("href")).toBe("/manual" + slug);
    expect(active.getAttribute("aria-current")).toBe("true");
    expect(document.querySelectorAll('nav a[aria-current]').length).toBe(1);
  }
  flushSync(() => navigate("/"));
  expect(document.querySelectorAll('nav a[aria-current]').length).toBe(0);
  expect(home.getAttribute("aria-current")).toBe("page");
});

test("六个栏目与入口一致，指南包含开发、构建和性能", () => {
  expect(chapters.map(item => item.label)).toEqual(["指南", "AOT DOM", "测试", "集成", "Wake Docs", "参考"]);
  for (const chapter of chapters) expect(chapterFor(chapter.slug)).toBe(chapter.label);
  expect(chapterFor("/wake-docs/ui")).toBe("Wake Docs");
  expect(chapterFor("/app/production-build")).toBe("指南");
  expect(chapterFor("/integration/remote-components")).toBe("集成");
  expect(chapterFor("/app/aot-dom-scope")).toBe("AOT DOM");
  expect(chapterFor("/styles/animation")).toBe("AOT DOM");
  expect(chapterFor("/testing/dom")).toBe("测试");
  expect(chapterFor("/reference/cli/build")).toBe("参考");
  expect(chapterFor("/start/benchmark")).toBe("指南");
  expect(chapterFor("/start/dom-benchmark")).toBe("指南");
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
  await render(<Navigation {...props} />);
  expect(screen.queryByText("开发服务器")).toBeNull();
  for (const { label, slug } of chapters) {
    const tab = screen.getByRole("link", { name: label });
    expect(tab.getAttribute("href")).toBe("/manual" + slug);
    expect(tab.hasAttribute("aria-current")).toBe(label === "测试");
  }
  expect(screen.getByText("测试组件").getAttribute("aria-current")).toBe("page");
  const target = screen.getByText("选择环境");
  expect(target.getAttribute("href")).toBe("/manual/testing/environments");
  await userEvent.setup().click(target);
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
  await render(<Directory />);
  const button = () => screen.getByRole("button", { name: "命令行" });
  const user = userEvent.setup();
  for (const expected of ["true", "false"]) {
    button().focus();
    await user.click(button());
    expect(button().getAttribute("aria-expanded")).toBe(expected);
    expect(document.activeElement === button()).toBe(true);
  }
});
