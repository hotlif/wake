# @crab-dev/wake-polyfill

## 0.9.0

No changes in this release.

## 0.8.0

No changes in this release.

## 0.7.0

### Minor Changes

- 481fe2a: Rename `wake-polyfill` to `@crab-dev/wake-polyfill`. Applications using `polyfill = "usage"` must install the scoped package as a runtime dependency. Update explicit imports to `@crab-dev/wake-polyfill/<module>`.

## 0.6.1

No changes in this release.

## 0.6.0

No changes in this release.

## 0.5.0

### Patch Changes

- 6ce1d10: 将按需加载的 wake-polyfill 纳入统一发布，修复 Chromium 上 toSorted 的兼容性判断。全局测试钩子的超时预算从测试环境初始化完成后开始计算，避免初始化中断导致清理失败。
