import assert from 'node:assert/strict'
import { describe, it } from 'node:test'

import { withoutUnavailable } from './hide-unavailable.ts'

const delays: Record<string, number> = { a: 120, b: 0, c: -1, d: -2, e: 0 }
const list = Object.keys(delays).map((name) => ({ name }))
const delayOf = (proxy: { name: string }) => delays[proxy.name]

describe('скрыть недоступные', () => {
  it('прячет только не ответивших, не мерянные и идущие в проверке остаются', () => {
    assert.deepEqual(
      withoutUnavailable(list, undefined, delayOf).map((p) => p.name),
      ['a', 'c', 'd'],
    )
  })

  it('выбранный узел не прячется, даже если не ответил', () => {
    assert.deepEqual(
      withoutUnavailable(list, 'e', delayOf).map((p) => p.name),
      ['a', 'c', 'd', 'e'],
    )
  })
})
