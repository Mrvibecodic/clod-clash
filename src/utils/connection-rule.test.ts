import assert from 'node:assert/strict'
import { describe, it } from 'node:test'

import { connectionRules } from './connection-rule.ts'

const facts = (
  metadata: Partial<{ host: string; destinationIP: string; process: string }>,
  chains: string[] = ['node-1', 'Proxy'],
) => ({
  metadata: { host: '', destinationIP: '', process: '', ...metadata },
  chains,
})

describe('правило из соединения', () => {
  it('по домену, адресу и программе — что есть у соединения', () => {
    assert.deepEqual(
      connectionRules(
        facts({
          host: 'example.com',
          destinationIP: '93.184.216.34',
          process: 'chrome.exe',
        }),
      ).map((r) => r.rule),
      [
        'DOMAIN,example.com,Proxy',
        'IP-CIDR,93.184.216.34/32,Proxy',
        'PROCESS-NAME,chrome.exe,Proxy',
      ],
    )
  })

  it('адрес вместо домена — только правило по адресу', () => {
    assert.deepEqual(
      connectionRules(
        facts({ host: '10.0.0.1', destinationIP: '10.0.0.1' }),
      ).map((r) => r.kind),
      ['ip'],
    )
  })

  it('IPv6 — своим типом и с маской на один адрес', () => {
    assert.deepEqual(
      connectionRules(facts({ destinationIP: '2001:db8::1' })).map(
        (r) => r.rule,
      ),
      ['IP-CIDR6,2001:db8::1/128,Proxy'],
    )
  })

  it('без цепочки направление — напрямую', () => {
    assert.deepEqual(
      connectionRules(facts({ process: 'curl' }, [])).map((r) => r.rule),
      ['PROCESS-NAME,curl,DIRECT'],
    )
  })

  it('в глобальном режиме — туда, что выбрано в GLOBAL', () => {
    const rule = (chains: string[], globalMode: boolean) =>
      connectionRules(facts({ process: 'curl' }, chains), globalMode).map(
        (r) => r.rule,
      )
    assert.deepEqual(rule(['node-1', 'GLOBAL'], true), [
      'PROCESS-NAME,curl,node-1',
    ])
    assert.deepEqual(rule(['node-1', 'Proxy', 'GLOBAL'], true), [
      'PROCESS-NAME,curl,Proxy',
    ])
    // Своя группа GLOBAL в режиме правил — обычная группа.
    assert.deepEqual(rule(['node-1', 'GLOBAL'], false), [
      'PROCESS-NAME,curl,GLOBAL',
    ])
  })

  it('значение с запятой и политика с пробелами по краям правила не дают', () => {
    assert.deepEqual(
      connectionRules(facts({ process: 'curl' }, [' Proxy '])),
      [],
    )
    assert.deepEqual(connectionRules(facts({ process: 'a,b.exe' })), [])
    assert.deepEqual(
      connectionRules(facts({ process: 'curl' }, ['Pro,xy'])),
      [],
    )
  })

  it('пустое соединение — ни одного правила', () => {
    assert.deepEqual(connectionRules(facts({})), [])
  })
})
