import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { afterEach, describe, it } from 'node:test'

import parseTraffic, { parseSpeed, setTrafficLocale } from './parse-traffic.ts'

describe('разбор трафика', () => {
  afterEach(() => setTrafficLocale('en'))

  it('от тысячи — следующая единица, а не четыре цифры', () => {
    assert.equal(parseTraffic(1024 * 1018), '0.994 MB')
    assert.equal(parseTraffic(1024 * 999.6), '0.976 MB')
    assert.equal(parseSpeed(1000), '0.977 KB/s')
  })

  it('ниже тысячи остаётся три значащие цифры', () => {
    assert.equal(parseTraffic(1024 * 999.4), '999 KB')
    assert.equal(parseTraffic(1024 ** 3 * 12.4), '12.4 GB')
  })

  // Примеры общие со строкой меню macOS (src-tauri/src/utils/speed.rs).
  it('скорость — как в строке меню', () => {
    const { point, comma } = JSON.parse(
      readFileSync(new URL('./speed-cases.json', import.meta.url), 'utf8'),
    ) as Record<'point' | 'comma', [number, string][]>
    for (const [bytes, shown] of point) assert.equal(parseSpeed(bytes), shown)
    setTrafficLocale('ru')
    for (const [bytes, shown] of comma) assert.equal(parseSpeed(bytes), shown)
  })

  it('с заданными знаками после запятой — ровно столько', () => {
    assert.equal(parseTraffic(1024 ** 3 * 12.4, 2), '12.40 GB')
    assert.equal(parseTraffic(1024 ** 3 * 123.456, 2), '123.46 GB')
    assert.equal(parseTraffic(1024 ** 3 * 999.996, 2), '0.98 TB')
    assert.equal(parseTraffic(1024 ** 3 * 999.99, 2), '999.99 GB')
    assert.equal(parseTraffic(512, 2), '512 B')
    assert.equal(parseTraffic(0, 2), '0 B')
    setTrafficLocale('ru')
    assert.equal(parseTraffic(1024 ** 3 * 12.4, 2), '12,40 GB')
  })

  it('разделитель дробной части — по языку, единицы английские', () => {
    setTrafficLocale('ru')
    assert.equal(parseTraffic(1024 ** 3 * 12.4), '12,4 GB')
    assert.equal(parseTraffic(512), '512 B')
    setTrafficLocale('en')
    assert.equal(parseTraffic(1024 ** 3 * 12.4), '12.4 GB')
  })
})
