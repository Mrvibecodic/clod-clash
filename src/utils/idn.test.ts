import assert from 'node:assert/strict'
import { describe, it } from 'node:test'

import { hostForDisplay } from './idn.ts'

describe('кириллические домены', () => {
  it('в кириллических зонах — по-русски', () => {
    assert.equal(hostForDisplay('xn--d1acufc.xn--p1ai'), 'домен.рф')
    assert.equal(hostForDisplay('xn--80aswg.xn--p1acf'), 'сайт.рус')
    assert.equal(hostForDisplay('www.xn--e1afmkfd.xn--p1ai'), 'www.пример.рф')
    assert.equal(hostForDisplay('XN--E1AFMKFD.XN--80ADXHKS'), 'пример.москва')
    assert.equal(hostForDisplay('2gis.xn--p1ai'), '2gis.рф')
  })

  it('прочие зоны и обычные адреса — как есть', () => {
    assert.equal(hostForDisplay('xn--e1afmkfd.com'), 'xn--e1afmkfd.com')
    assert.equal(hostForDisplay('xn--mnchen-3ya.de'), 'xn--mnchen-3ya.de')
    assert.equal(hostForDisplay('example.com'), 'example.com')
    assert.equal(hostForDisplay('93.184.216.34'), '93.184.216.34')
    assert.equal(hostForDisplay(''), '')
  })

  it('смесь алфавитов в метке не расшифровывается', () => {
    assert.equal(
      hostForDisplay('xn--pypal-4ve.xn--p1ai'),
      'xn--pypal-4ve.xn--p1ai',
    )
  })

  it('испорченная запись — как есть', () => {
    assert.equal(
      hostForDisplay('xn--d1acufc!.xn--p1ai'),
      'xn--d1acufc!.xn--p1ai',
    )
    assert.equal(
      hostForDisplay('xn--zzzzzzzzzz.xn--p1ai'),
      'xn--zzzzzzzzzz.xn--p1ai',
    )
    assert.equal(hostForDisplay('xn--.xn--p1ai'), 'xn--.xn--p1ai')
    const huge = `xn--${'a'.repeat(150000)}.xn--p1ai`
    assert.equal(hostForDisplay(huge), huge)
  })
})
