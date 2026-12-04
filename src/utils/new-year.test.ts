import assert from 'node:assert/strict'
import { test } from 'node:test'

import { newYearDecorOn } from './new-year.ts'

const at = (month: number, day: number, hour = 12) =>
  new Date(2026, month, day, hour).getTime()

test('оформление — с 1 декабря по 31 января по местным часам', () => {
  for (let month = 0; month < 12; month++) {
    const season = month === 11 || month === 0
    assert.equal(newYearDecorOn({}, at(month, 15)), season, `месяц ${month}`)
  }
  assert.equal(newYearDecorOn({}, at(10, 30, 23)), false)
  assert.equal(newYearDecorOn({}, at(11, 1, 0)), true)
  assert.equal(
    newYearDecorOn({}, new Date(2027, 0, 31, 23, 59).getTime()),
    true,
  )
  assert.equal(newYearDecorOn({}, new Date(2027, 1, 1, 0, 0).getTime()), false)
})

test('выключенный тумблер и ещё не прочитанные настройки — без оформления', () => {
  assert.equal(
    newYearDecorOn({ enable_new_year_decor: false }, at(11, 20)),
    false,
  )
  assert.equal(
    newYearDecorOn({ enable_new_year_decor: true }, at(11, 20)),
    true,
  )
  assert.equal(newYearDecorOn(undefined, at(11, 20)), false)
  assert.equal(newYearDecorOn(null, at(11, 20)), false)
})
