import assert from 'node:assert/strict'
import { test } from 'node:test'

import { clearOf, placeSky, type SkyItem } from './sky-place.ts'

const MOON: SkyItem = {
  box: { left: -28, top: -28, right: 28, bottom: 28 },
  home: { x: 400, y: 300 },
  area: { left: 0, top: 0, right: 560, bottom: 600 },
}

test('без текста рядом луна остаётся на своём месте', () => {
  assert.deepEqual(placeSky([MOON], [], []), [{ x: 400, y: 300 }])
})

test('луна уходит с текста к ближайшему свободному месту', () => {
  const text = { left: 340, top: 280, right: 480, bottom: 320 }
  const [place] = placeSky([MOON], [text], [])
  assert.ok(place)
  const rect = {
    left: place.x - 28,
    top: place.y - 28,
    right: place.x + 28,
    bottom: place.y + 28,
  }
  const apart =
    rect.right + 8 <= text.left ||
    text.right + 8 <= rect.left ||
    rect.bottom + 8 <= text.top ||
    text.bottom + 8 <= rect.top
  assert.ok(apart, JSON.stringify(place))
  assert.ok(Math.abs(place.y - 300) <= 80, JSON.stringify(place))
})

test('места нет — предмет не рисуется', () => {
  const wall = { left: -100, top: -100, right: 700, bottom: 700 }
  assert.deepEqual(placeSky([MOON], [wall], []), [null])
})

test('второй предмет не ложится на первый', () => {
  const sleigh: SkyItem = { ...MOON, home: { x: 400, y: 300 } }
  const [moon, second] = placeSky([MOON, sleigh], [], [])
  assert.deepEqual(moon, { x: 400, y: 300 })
  assert.ok(second)
  assert.ok(
    Math.abs(second.x - 400) >= 64 || Math.abs(second.y - 300) >= 64,
    JSON.stringify(second),
  )
})

const apart = (place: { x: number; y: number }, block: typeof CARD) =>
  place.x + 28 + 8 <= block.left ||
  block.right + 8 <= place.x - 28 ||
  place.y + 28 + 8 <= block.top ||
  block.bottom + 8 <= place.y - 28

const CARD = { left: 380, top: 260, right: 560, bottom: 420 }

test('край блока не режет луну: она уходит на открытое место', () => {
  const [place] = placeSky([MOON], [], [CARD])
  assert.ok(place)
  assert.ok(apart(place, CARD), JSON.stringify(place))
})

test('открытого места нет — луна целиком под блоком', () => {
  const page = { left: -50, top: -50, right: 650, bottom: 650 }
  const [place] = placeSky([MOON], [], [page])
  assert.deepEqual(place, { x: 400, y: 300 })
  const half = { left: 0, top: 0, right: 420, bottom: 600 }
  const rest = { left: 420, top: 0, right: 600, bottom: 600 }
  const [split] = placeSky([MOON], [], [half, rest])
  assert.ok(split)
  const within = (b: typeof CARD) =>
    split.x - 28 >= b.left + 8 &&
    split.x + 28 <= b.right - 8 &&
    split.y - 28 >= b.top + 8 &&
    split.y + 28 <= b.bottom - 8
  assert.ok(within(half) || within(rest), JSON.stringify(split))
})

test('след саней не ложится на текст', () => {
  const text = { left: 100, top: 100, right: 200, bottom: 120 }
  assert.equal(clearOf({ x: 150, y: 110 }, [text]), false)
  assert.equal(clearOf({ x: 203, y: 110 }, [text]), false)
  assert.equal(clearOf({ x: 210, y: 110 }, [text]), true)
  assert.equal(clearOf({ x: 150, y: 110 }, []), true)
})
