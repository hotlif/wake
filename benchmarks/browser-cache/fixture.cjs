// Only copy pinned inputs into the disposable fixture. Never install into the workspace.
const fs = require('node:fs')
const { dirname, join } = require('node:path')
const { createHash } = require('node:crypto')
const base = process.argv[2]
const root = join(base, 'app')
const write = (path, body) => {
  const file = join(root, path)
  fs.mkdirSync(dirname(file), { recursive: true })
  fs.writeFileSync(file, body)
}
fs.mkdirSync(root)
fs.writeFileSync(join(base, 'fixture'), 'wake.p6')
const workspace = join(__dirname, '../../npm/aot-dom')
const { name, version } = JSON.parse(fs.readFileSync(join(workspace, 'package.json'), 'utf8'))
function digest(home, copy) {
  const hash = createHash('sha256')
  const modules = fs.readdirSync(join(home, 'dist')).filter(file => file.endsWith('.mjs')).sort()
  for (const path of ['package.json', ...modules.map(file => 'dist/' + file)]) {
    const data = fs.readFileSync(join(home, path))
    hash
      .update(path + '\0')
      .update(data)
      .update('\0')
    if (copy) write('node_modules/' + name + '/' + path, data)
  }
  return hash.digest('hex')
}
const source = process.env.WAKE_P6_MODULES ? join(process.env.WAKE_P6_MODULES, name) : workspace
const pinned = digest(workspace, false)
if (digest(source, true) !== pinned) throw new Error('unexpected dependency bytes: ' + name)
fs.writeFileSync(join(base, 'aot-dom.sha256'), pinned)
write(
  'package.json',
  JSON.stringify({ name: 'wake-p6', version: '1.0.0', private: true, dependencies: { [name]: version } }),
)
write('wake.config.toml', '[html]\nentry="src/main.js"\n')
write('src/main.css', 'body{--boot:ready;font-family:system-ui}')
write(
  'src/main.js',
  `
import {jsx} from '@crab-dev/aot-dom/jsx-runtime'
import {mount as attach} from '@crab-dev/aot-dom'
import './main.css'
const root=document.body.appendChild(document.createElement('div'))
let dispose
const routes={home:()=>import('./home.js'),orders:()=>import('./orders.js'),reports:()=>import('./reports.js')}
globalThis.effects={}
globalThis.mount=(name,children)=>{
  dispose?.()
  dispose=attach(root,jsx('main',{'data-page':name,children}))
  if(!document.querySelector('main').offsetHeight)throw Error('empty page')
}
globalThis.run=action=>globalThis.task=action()
globalThis.nav=async name=>{const page=await routes[name]();page.render()}
run(()=>nav(location.pathname.slice(1)||'home')).then(()=>{globalThis.readyAt=performance.now()},e=>{globalThis.startError=String(e)})
`,
)
write(
  'src/home.js',
  `import {jsx} from '@crab-dev/aot-dom/jsx-runtime'
export function render(){mount('home',[jsx('button',{id:'menu',onClick:()=>run(()=>nav('orders')),children:'Orders'})])}`,
)
write(
  'src/reports.js',
  `import {jsx} from '@crab-dev/aot-dom/jsx-runtime'
import './reports.css'
export function render(){mount('reports',[jsx('h1',{children:'Reports'})])}`,
)
write('src/reports.css', 'h1{color:navy}body{--reports:ready}')
write('src/orders.css', 'section{padding:4px}body{--orders:ready}')
write(
  'src/orders.js',
  `
import {jsx} from '@crab-dev/aot-dom/jsx-runtime'
import './orders.css'
const open=async()=>{const dialog=await import('./dialog.js');dialog.show()}
const pair=async()=>{const [s,t]=await Promise.all([import('rc-select'),import('rc-tree')]);document.querySelector('section').textContent=s.value()+'|'+t.value()}
const panel=async()=>{const p=await import('./panel.js');p.open()}
const btn=(id,action)=>jsx('button',{id,onClick:()=>run(action),children:id})
export function render(){mount('orders',[jsx('h1',{children:'Orders revision-A'}),btn('open',open),btn('pair',pair),btn('panel',panel),jsx('section',{})])}
`,
)
write(
  'src/dialog.js',
  `
import {button} from 'rc-button'
import './dialog.css'
export function show(){
  const area=document.querySelector('section')
  area.innerHTML='<button id="confirm">'+button()+'</button><button id="close">Close</button>'
  area.querySelector('#close').onclick=()=>area.replaceChildren()
  area.querySelector('#confirm').onclick=()=>run(async()=>{const e=await import('./excel.js');area.dataset.result=e.save()})
}`,
)
write('src/dialog.css', 'body{--dialog:ready}#confirm{color:green}')
write('src/excel.js', `effects.excel=(effects.excel||0)+1;export function save(){return 'XLSX'}`)
const pkg = (name, code, version = '1.0.0') => {
  const path = 'node_modules/' + name
  write(path + '/package.json', JSON.stringify({ name: name.split('/').pop(), version, main: 'index.js' }))
  write(path + '/index.js', code)
}
pkg('rc-hooks', "export const hooks=()=>'Hooks'")
pkg('rc-spin', "import {hooks} from 'rc-hooks'; export const spin=()=>'Spin'+hooks()")
pkg('rc-button', "import {spin} from 'rc-spin'; export const button=()=>'Button revision-A '+spin()")
pkg('rc-virtual', "effects.virtual=(effects.virtual||0)+1;export const virtual=()=>'Virtual'", '0.1.2')
for (const [name, version] of [
  ['select', '0.0.3'],
  ['tree', '0.0.2'],
]) {
  pkg(
    'rc-' + name,
    "import {virtual} from 'rc-virtual';import {check} from 'rc-checkbox';export const value=()=>'" +
      name +
      "'+virtual()+check()",
  )
  pkg('rc-' + name + '/node_modules/rc-checkbox', "export const check=()=>'" + version + "'", version)
}
const parts = Array.from({ length: 6 }, (_, i) => 'item' + i)
for (const p of parts) pkg('rc-' + p, 'export const ' + p + "='" + p + "'")
write(
  'src/panel.js',
  parts.map((p) => 'import {' + p + "} from 'rc-" + p + "'").join('\n') +
    `
export function open(){
  const area=document.querySelector('section')
  area.innerHTML='<button id="nested">'+[${parts.join(',')}].join(',')+'</button>'
  area.firstChild.onclick=()=>run(async()=>{const d=await import('./details.js');area.textContent=d.value()})
}`,
)
write('src/details.js', "import './details.css';export const value=()=>'Details'")
write('src/details.css', 'body{--details:ready}')
