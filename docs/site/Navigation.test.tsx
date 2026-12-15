import { bind, flushSync, useCell } from "@crab-dev/aot-dom";
import { expect, test } from "@crab-dev/wake/test";
import { render, screen, userEvent } from "@crab-dev/wake/test/dom";
import type { HeaderProps, NavigationProps } from "@crab-dev/wake/docs";
import { Navigation, chapterFor } from "./Navigation";
import ui from "./ui";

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
  flushSync(() => navigate("/"));
  expect(home.getAttribute("aria-current")).toBe("page");
});

test("不同栏目各自显示目录，学习保留开发、构建和进阶入口", () => {
  expect(chapterFor("/app/production-build")).toBe("学习");
  expect(chapterFor("/integration/remote-components")).toBe("学习");
  expect(chapterFor("/app/aot-dom-scope")).toBe("AOT DOM");
  expect(chapterFor("/styles/animation")).toBe("AOT DOM");
  expect(chapterFor("/testing/dom")).toBe("测试");
  expect(chapterFor("/reference/cli/build")).toBe("API 参考");
  expect(chapterFor("/start/benchmark")).toBe("Benchmark");
  expect(chapterFor("/start/dom-benchmark")).toBe("Benchmark");
});

test("从测试目录打开当前章节，保留原始地址和路由回调", async () => {
  const page = (slug: string, title: string) => ({ slug, title, href: "/manual" + slug });
  let destination = "";
  const props: Pick<NavigationProps, "groups" | "current" | "onNavigate" | "toggleSection" | "route"> = {
    current: "/testing/dom",
    groups: [
      { id: "app", title: "开发应用", pages: [page("/app/dev-server", "开发服务器")], sections: [] },
      { id: "testing", title: "测试与验证", pages: [page("/testing/overview", "认识 Wake Test")],
        sections: [{ id: "testing/browser", title: "组件与浏览器测试", active: true, expanded: true,
          pages: [page("/testing/dom", "测试组件"), page("/testing/environments", "选择环境")] }] },
    ],
    route: { path: "/testing/dom", page: null, href: slug => "/manual" + slug, navigate() {}, focusContent() {} },
    onNavigate(slug) { destination = slug; }, toggleSection() {},
  };
  await render(<Navigation {...props} />);
  expect(screen.queryByText("开发服务器")).toBeNull();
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
