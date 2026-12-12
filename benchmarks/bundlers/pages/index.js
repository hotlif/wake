import { runApplication } from '../input/src/application.js'

export default function Home() {
  const result = 'northstar=' + JSON.stringify(runApplication()) + '\n'
  return <main id="northstar">{encodeURIComponent(result)}</main>
}
