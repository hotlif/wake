import assert from 'node:assert/strict'
import { readdirSync } from 'node:fs'
import { serve } from './fixtures.mjs'

const demos = {
  'styles/local-styles': async (frame, page) => {
    const article = frame.locator('article')
    await frame.locator('article > h2').waitFor()
    for (const [width, expected] of [[1600, '16px'], [390, '12px']]) {
      await page.setViewportSize({ width, height: 960 })
      assert.equal(await article.evaluate(el => getComputedStyle(el).padding), expected)
    }
    await page.setViewportSize({ width: 1600, height: 960 })
  },
  'styles/dynamic-values': async frame => {
    const input = frame.locator('[type=range]')
    await input.fill('35')
    await frame.locator('[role=progressbar][aria-valuenow="35"]').waitFor()
  },
  'styles/composition': async frame => {
    const item = frame.getByText('可组合项目')
    const initial = await item.getAttribute('class')
    await frame.getByText('紧凑').click()
    assert.notEqual(await item.getAttribute('class'), initial)
  },
  'styles/animation': async (frame, page) => {
    const panel = frame.getByText('内容始终可读', { exact: false })
    await panel.evaluate(async el => {
      await Promise.all(el.getAnimations().map(a => a.finished))
      el.parentElement.addEventListener('animationstart', event => {
        event.target.dataset.replayed = 'true'
      }, { once: true })
    })
    await frame.getByText('重新播放').click()
    await frame.locator('[data-replayed="true"]').waitFor()
    await page.emulateMedia({ reducedMotion: 'reduce' })
    assert.equal(await panel.evaluate(el => getComputedStyle(el).animationName), 'none')
    await page.emulateMedia({ reducedMotion: 'no-preference' })
  },
  'styles/global-styles': async frame => {
    const section = frame.locator('section.crab-global-demo')
    assert.equal(await section.evaluate(el => getComputedStyle(el).padding), '18px')
  },
  'styles/static-boundary': async frame => {
    const token = frame.getByText('静态求值成功')
    assert.deepEqual(await token.evaluate(el => {
      const style = getComputedStyle(el.parentElement)
      return [style.gap, style.padding, style.color]
    }), ['8px', '16px', 'rgb(15, 118, 110)'])
  },
  'wake-docs/demos': async frame => {
    await frame.getByText('开始构建').click()
    await frame.getByText('已完成 1 次构建').waitFor()
  },
}

// History navigation can change the product while the search dialog stays open.
async function checkProductSearch(context, origin) {
  const page = await context.newPage()
  await page.setViewportSize({ width: 390, height: 820 })
  await page.goto(origin + '/css/')
  await page.locator('.wake-launcher').click()
  await page.locator('.wake-products a[href="/test"]').click()
  await page.locator('.product-home[data-space="test"]').waitFor()
  await page.locator('.wake-search').click()
  await page.locator('.search-results[aria-busy="false"]').waitFor()
  const input = page.getByRole('combobox')
  const first = page.locator('.search-result strong').first()
  assert.equal(await first.textContent(), 'Wake Test')
  await input.fill('选择样式方案')
  await page.locator('.empty-search').waitFor()
  await page.goBack()
  await page.locator('.product-home[data-space="css"]').waitFor()
  assert.equal(await input.inputValue(), '选择样式方案')
  assert.equal(await first.textContent(), '选择样式方案')
  await input.press('Enter')
  await page.waitForURL(url => url.pathname === '/styles/overview')
  await input.waitFor({ state: 'hidden' })
  await page.close()
}

export async function checkSite(browser, dir) {
  const routes = readdirSync(dir, { recursive: true })
    .filter(f => /(^|\/)index\.html$/.test(f)).map(f => '/' + f.slice(0, -10))
  const pages = new Map()
  const checked = new Set()
  const errors = []
  const context = await browser.newContext({ serviceWorkers: 'block', viewport: { width: 1600, height: 960 } })
  context.setDefaultTimeout(12000)
  context.on('weberror', event => errors.push(event.page()?.url() + ': ' + event.error().message))
  try {
    await serve(dir, async origin => {
      await checkProductSearch(context, origin)
      async function worker() {
        const page = await context.newPage()
        while (routes.length) {
          const path = routes.shift()
          await page.goto(origin + path, { waitUntil: 'domcontentloaded' })
          await page.locator('.mdx-content').first().waitFor({ state: 'attached' })
          pages.set(path, await page.evaluate(() => ({
            ids: Array.from(document.querySelectorAll('[id]'), el => el.id),
            links: Array.from(document.querySelectorAll('.mdx-content a[href], .toc a[href]'), el => el.href),
          })))
          const slug = path.slice(1, -1)
          if (Object.hasOwn(demos, slug)) {
            const iframe = page.locator('.mdx-content iframe').first()
            await iframe.scrollIntoViewIfNeeded()
            await demos[slug](iframe.contentFrame(), page)
            checked.add(slug)
          }
        }
      }
      await Promise.all(Array.from({ length: 3 }, worker))
      for (const [path, { links }] of pages) {
        for (const href of links) {
          const url = new URL(href)
          if (url.origin !== origin) continue
          const target = pages.get(url.pathname.replace(/\/?$/, '/'))
          if (!target || (url.hash && !target.ids.includes(decodeURIComponent(url.hash.slice(1))))) {
            errors.push(path + ' → ' + href)
          }
        }
      }
    })
  } finally {
    await context.close()
  }
  assert.deepEqual(errors, [])
  assert.deepEqual(checked, new Set(Object.keys(demos)))
  assert.equal(checked.size, readdirSync('docs/examples', { recursive: true }).filter(f => f.endsWith('.demo.tsx')).length)
  console.log('Verified', pages.size, 'routes, internal links, heading targets and', checked.size, 'live demos')
}
