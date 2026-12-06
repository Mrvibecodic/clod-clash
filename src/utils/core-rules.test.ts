import assert from 'node:assert/strict'
import { test } from 'node:test'

import { ownRuleRows, ownRulesOf, ruleCode } from './core-rules.ts'

test('тип правила от ядра показывается так же, как в подписке', () => {
  assert.equal(ruleCode('DomainSuffix'), 'DOMAIN-SUFFIX')
  assert.equal(ruleCode('IPCIDR'), 'IP-CIDR')
  assert.equal(ruleCode('SubRules'), 'SUB-RULE')
  assert.equal(ruleCode('Match'), 'MATCH')
  assert.equal(ruleCode('SomethingNew'), 'SomethingNew')
})

test('свои правила из файла: только строки, сломанное и пустое — без своих', () => {
  assert.deepEqual(
    ownRulesOf({
      prepend: ['A,1,X', 2, null],
      append: ['B,2,X'],
      delete: ['C'],
    }),
    { prepend: ['A,1,X'], append: ['B,2,X'] },
  )
  for (const doc of [null, undefined, 'text', 5, [], { prepend: 'A,1,X' }]) {
    assert.deepEqual(ownRulesOf(doc), { prepend: [], append: [] })
  }
})

const core = (...rules: [string, string, string?][]) =>
  rules.map(([type, proxy, payload = '']) => ({ type, proxy, payload }))

test('свои правила в начале и в конце узнаются по месту, типу и политике', () => {
  const rows = ownRuleRows(
    core(
      ['DomainSuffix', 'Group', 'Example.com'],
      ['IPCIDR', 'DIRECT', '::1/128'],
      ['GeoIP', 'DIRECT', 'cn'],
      ['Match', 'Group'],
      ['DstPort', 'REJECT', '25'],
    ),
    {
      prepend: ['DOMAIN-SUFFIX,example.com,Group', 'IP-CIDR6,::1/128,DIRECT'],
      append: ['DST-PORT,25,REJECT'],
    },
  )
  assert.deepEqual(
    [...rows],
    [
      [0, { position: 'prepend', rule: 'DOMAIN-SUFFIX,example.com,Group' }],
      [1, { position: 'prepend', rule: 'IP-CIDR6,::1/128,DIRECT' }],
      [4, { position: 'append', rule: 'DST-PORT,25,REJECT' }],
    ],
  )
})

test('блок не совпал целиком — его строки не помечаются', () => {
  const list = core(
    ['GeoSite', 'Group'],
    ['DomainSuffix', 'REJECT'],
    ['Match', 'Group'],
  )
  // политику заменили при сборке, перед своими что-то вставили
  assert.equal(
    ownRuleRows(list, { prepend: ['DOMAIN-SUFFIX,a.com,Group'], append: [] })
      .size,
    0,
  )
  assert.equal(
    ownRuleRows(list, {
      prepend: ['GEOSITE,ads,Group', 'DOMAIN-SUFFIX,a.com,Group'],
      append: [],
    }).size,
    0,
  )
  // в конце не то правило
  assert.equal(
    ownRuleRows(list, { prepend: [], append: ['DOMAIN,b.com,Group'] }).size,
    0,
  )
})

test('своих больше, чем правил в ядре, или блоки перекрываются — меток нет', () => {
  const list = core(['Domain', 'X', 'a'])
  assert.equal(
    ownRuleRows(list, { prepend: ['DOMAIN,a,X', 'DOMAIN,b,X'], append: [] })
      .size,
    0,
  )
  const rows = ownRuleRows(list, {
    prepend: ['DOMAIN,a,X'],
    append: ['DOMAIN,a,X'],
  })
  assert.deepEqual([...rows.keys()], [0])
  assert.equal(rows.get(0)?.position, 'prepend')
})

test('тот же тип и политика, но другое значение — не своё', () => {
  const list = core(['DomainSuffix', 'DIRECT', 'other.com'], ['Match', 'P'])
  assert.equal(
    ownRuleRows(list, {
      prepend: ['DOMAIN-SUFFIX,mine.com,DIRECT'],
      append: [],
    }).size,
    0,
  )
})

test('значение, которое ядро переписывает, не сверяется', () => {
  const list = core(['IPCIDR', 'DIRECT', '10.0.0.0/8'], ['Match', 'P'])
  assert.equal(
    ownRuleRows(list, { prepend: ['IP-CIDR,10.1.2.3/8,DIRECT'], append: [] })
      .size,
    1,
  )
})

test('с флажком src ядро меняет тип на SRC — правило всё равно своё', () => {
  const list = core(
    ['SrcIPCIDR', 'DIRECT', '10.0.0.0/8'],
    ['SrcGeoIP', 'DIRECT', 'zz'],
    ['Match', 'P'],
  )
  assert.equal(
    ownRuleRows(list, {
      prepend: ['IP-CIDR,10.0.0.0/8,DIRECT,src', 'GEOIP,ZZ,DIRECT,src'],
      append: [],
    }).size,
    2,
  )
})

test('флажок src после политики не ломает сверку', () => {
  const list = core(['SrcIPCIDR', 'DIRECT', '10.0.0.0/8'], ['Match', 'P'])
  assert.equal(
    ownRuleRows(list, {
      prepend: ['SRC-IP-CIDR,10.0.0.0/8,DIRECT,src'],
      append: [],
    }).size,
    1,
  )
})
