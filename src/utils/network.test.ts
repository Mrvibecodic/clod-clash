import assert from 'node:assert/strict'
import { registerHooks } from 'node:module'
import { describe, it } from 'node:test'

// `validator` импортирует свои файлы без расширения — Node их не находит.
registerHooks({
  resolve: (specifier, context, next) => {
    try {
      return next(specifier, context)
    } catch {
      return next(`${specifier}.js`, context)
    }
  },
})

const { proxyHostToSave } = await import('./network.ts')

describe('адрес системного прокси', () => {
  it('сохранённый IPv6 в скобках принимается снова, без второй пары скобок', () => {
    for (const address of ['fe80::1', '[fe80::1]', ' [fe80::1] ']) {
      assert.equal(proxyHostToSave(address), '[fe80::1]')
    }
    assert.equal(proxyHostToSave('::1'), '[::1]')
  })

  it('IPv4 и имена — как есть', () => {
    for (const host of [
      '127.0.0.1',
      '192.168.1.10',
      'localhost',
      'DESKTOP-1A2B3C',
      'my-pc.local',
    ]) {
      assert.equal(proxyHostToSave(host), host)
    }
  })

  it('не адрес и не имя — отказ', () => {
    for (const text of [
      '',
      ' ',
      '[',
      '[fe80::1',
      'a b',
      'http://a',
      '999.1.1.1',
      'Мой-ПК.local',
    ]) {
      assert.equal(proxyHostToSave(text), null)
    }
  })
})
