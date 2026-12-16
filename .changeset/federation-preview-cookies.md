---
"@crab-dev/wake": patch
---

修复需要登录的同源预览站点加载 Federation 清单和资源时因缺少 Cookie 返回 401 的问题。跨源请求仍不携带凭据。
