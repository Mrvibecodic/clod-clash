import assert from 'node:assert/strict'
import { registerHooks } from 'node:module'
import { it, mock } from 'node:test'

const module = (source: string) => `data:text/javascript,${source}`
const stubs: Record<string, string> = {
  react: module('export const useSyncExternalStore = (s) => s'),
  '@tauri-apps/api/event': module('export const TauriEvent = {}'),
  '@tauri-apps/api/window': module(
    'export const getCurrentWindow = () => globalThis.appWindow',
  ),
}
registerHooks({
  resolve: (specifier, context, next) =>
    next(stubs[specifier] ?? specifier, context),
})

let shown = false
let asked = 0
const listen = async () => () => {}
Object.assign(globalThis, {
  document: { visibilityState: 'visible', addEventListener: () => {} },
  window: { addEventListener: () => {} },
  appWindow: {
    isVisible: async () => {
      asked += 1
      return shown
    },
    isMinimized: async () => false,
    listen,
    onFocusChanged: listen,
    onResized: listen,
  },
})

const { useVisibility } = await import('./use-visibility.ts')
const subscribe = useVisibility() as unknown as (seen: () => void) => void

const pass = async (ms: number) => {
  mock.timers.tick(ms)
  for (let i = 0; i < 10; i++) await Promise.resolve()
}

it('окно, показанное после первого ответа, замечается сразу, а строки его не переспрашивают', async () => {
  let clock = 0
  mock.method(performance, 'now', () => clock)
  mock.timers.enable({ apis: ['setTimeout', 'setInterval'] })
  let changes = 0
  for (let i = 0; i < 3; i++) subscribe(() => (changes += 1))
  await pass(0)
  assert.equal(changes, 3, 'первый ответ — «не видно»')
  shown = true
  await pass(50)
  assert.equal(changes, 6, 'показанное окно замечено')
  await pass(700)

  const before = asked
  clock += 1000
  for (let i = 0; i < 20; i++) subscribe(() => {})
  await pass(1000)
  assert.equal(asked, before, 'свежий ответ не переспрашивается')
  clock += 5000
  subscribe(() => {})
  await pass(1000)
  assert.equal(asked, before + 2, 'устаревший — переспрашивается')
  mock.reset()
  mock.timers.reset()
})
