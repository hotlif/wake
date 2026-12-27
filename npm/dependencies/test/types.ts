import { get } from '@crab-dev/dependencies'

const name = await get('@acme/button')
const pinned = await get('@acme/button@1.2.3')
const a: 1 = name.button
const b: 1 = pinned.button
// @ts-expect-error unknown installed version
get('@acme/button@2.0.0')
// @ts-expect-error ranges cannot be used
get('@acme/button@^1.2.3')
// @ts-expect-error module exports are not any
name.missing
