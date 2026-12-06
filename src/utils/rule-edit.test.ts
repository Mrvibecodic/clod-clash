import assert from 'node:assert/strict'
import { test } from 'node:test'

import {
  buildRule,
  isDuplicateRule,
  placeRule,
  ruleForm,
  splitRule,
} from './rule-edit.ts'

const SHAPES = [
  { name: 'DOMAIN-SUFFIX' },
  { name: 'IP-CIDR', noResolve: true },
  { name: 'NETWORK', normalize: (value: string) => value.toLowerCase() },
  { name: 'AND' },
  { name: 'MATCH', required: false },
]

test('правило делится на тип, значение, политику и no-resolve', () => {
  assert.deepEqual(splitRule('IP-CIDR,1.1.1.0/24,DIRECT,no-resolve'), {
    type: 'IP-CIDR',
    content: '1.1.1.0/24',
    policy: 'DIRECT',
    noResolve: true,
    flags: [],
  })
  assert.deepEqual(splitRule('AND,((DOMAIN,a.com),(NETWORK,udp)),Group'), {
    type: 'AND',
    content: '((DOMAIN,a.com),(NETWORK,udp))',
    policy: 'Group',
    noResolve: false,
    flags: [],
  })
  // флажки после политики — не политика
  const withSrc = splitRule('IP-CIDR,10.0.0.0/8,Group,src,no-resolve')
  assert.equal(withSrc.policy, 'Group')
  assert.equal(withSrc.content, '10.0.0.0/8')
  assert.equal(withSrc.noResolve, true)
  assert.deepEqual(withSrc.flags, ['src'])
  // группа с именем флажка — политика, а не флажок
  assert.equal(splitRule('DOMAIN,a.com,src').policy, 'src')
  assert.equal(splitRule('MATCH,no-resolve').policy, 'no-resolve')
  // у правил с запятыми в значении политика — последнее поле, флажков нет
  assert.deepEqual(splitRule('AND,((DOMAIN,a),(NETWORK,udp)),src'), {
    type: 'AND',
    content: '((DOMAIN,a),(NETWORK,udp))',
    policy: 'src',
    noResolve: false,
    flags: [],
  })
  assert.equal(splitRule('DOMAIN-REGEX,^a,b$,src').content, '^a,b$')
  assert.equal(splitRule('match,DIRECT,no-resolve').policy, 'DIRECT')
  // пробел перед флажком ядро обрезает
  assert.equal(
    splitRule('IP-CIDR,10.0.0.0/8,DIRECT, no-resolve').policy,
    'DIRECT',
  )
  assert.equal(splitRule('MATCH,DIRECT').content, '')
  // «no-resolve» внутри значения — не признак
  assert.equal(
    splitRule('DOMAIN-SUFFIX,no-resolve.example.com,DIRECT').content,
    'no-resolve.example.com',
  )
})

test('правило собирается из формы как раньше', () => {
  assert.equal(
    buildRule(SHAPES[0], ' example.com ', 'Group', true),
    'DOMAIN-SUFFIX,example.com,Group',
  )
  assert.equal(
    buildRule(SHAPES[1], '1.1.1.0/24', 'DIRECT', true),
    'IP-CIDR,1.1.1.0/24,DIRECT,no-resolve',
  )
  assert.equal(
    buildRule(SHAPES[2], 'UDP', 'REJECT', false),
    'NETWORK,udp,REJECT',
  )
  assert.equal(buildRule(SHAPES[4], 'ignored', 'DIRECT', false), 'MATCH,DIRECT')
})

test('форма открывается только для правила, которое соберётся обратно слово в слово', () => {
  for (const raw of [
    'DOMAIN-SUFFIX,example.com,Group',
    'IP-CIDR,1.1.1.0/24,DIRECT,no-resolve',
    'AND,((DOMAIN,a.com),(NETWORK,udp)),DIRECT',
    'MATCH,DIRECT',
  ]) {
    assert.ok(ruleForm(raw, SHAPES), raw)
  }
  for (const raw of [
    // тип, которого нет в форме
    'DOMAIN-WILDCARD,*.example.com,DIRECT',
    // no-resolve у типа без этого флажка пропал бы
    'DOMAIN-SUFFIX,example.com,DIRECT,no-resolve',
    // регистр нормализуется — запись бы изменилась
    'NETWORK,UDP,DIRECT',
    // пробелы обрезаются
    'DOMAIN-SUFFIX, example.com,DIRECT',
    // флажок src формы нет — пропал бы
    'IP-CIDR,10.0.0.0/8,DIRECT,src',
  ]) {
    assert.equal(ruleForm(raw, SHAPES), null, raw)
  }
  const form = ruleForm('IP-CIDR,1.1.1.0/24,Group,no-resolve', SHAPES)
  assert.equal(form?.shape, SHAPES[1])
  assert.equal(form?.content, '1.1.1.0/24')
  assert.equal(form?.policy, 'Group')
  assert.equal(form?.noResolve, true)
})

const OWN = { prepend: ['A,1,X', 'B,2,X', 'C,3,X'], append: ['D,4,X'] }

test('дубль: изменяемое правило само себе не дубль, чужое — дубль', () => {
  const editing = { position: 'prepend' as const, rule: 'B,2,X' }
  assert.equal(isDuplicateRule(OWN, 'B,2,X', editing), false)
  assert.equal(isDuplicateRule(OWN, 'A,1,X', editing), true)
  assert.equal(isDuplicateRule(OWN, 'D,4,X', editing), true)
  assert.equal(isDuplicateRule(OWN, 'B,2,X', null), true)
  assert.equal(isDuplicateRule(OWN, 'E,5,X', null), false)
})

test('дубль: то же правило в другом списке — дубль и для изменяемого', () => {
  const own = { prepend: ['X,1,P'], append: ['X,1,P'] }
  const editing = { position: 'prepend' as const, rule: 'X,1,P' }
  // переезд в конец, где такое уже есть, — дубль
  assert.equal(isDuplicateRule(own, 'X,1,P', editing), true)
  assert.equal(
    isDuplicateRule({ prepend: ['X,1,P'], append: [] }, 'X,1,P', editing),
    false,
  )
})

test('новое правило встаёт в начало или в конец', () => {
  assert.deepEqual(placeRule(OWN, 'E,5,X', 'prepend', null).prepend, [
    'E,5,X',
    ...OWN.prepend,
  ])
  assert.deepEqual(placeRule(OWN, 'E,5,X', 'append', null).append, [
    'D,4,X',
    'E,5,X',
  ])
})

test('изменённое правило остаётся на своём месте', () => {
  const next = placeRule(OWN, 'B,22,Y', 'prepend', {
    position: 'prepend',
    rule: 'B,2,X',
  })
  assert.deepEqual(next.prepend, ['A,1,X', 'B,22,Y', 'C,3,X'])
  assert.deepEqual(next.append, OWN.append)
})

test('при смене места правило переезжает, а не копируется', () => {
  const toEnd = placeRule(OWN, 'B,2,X', 'append', {
    position: 'prepend',
    rule: 'B,2,X',
  })
  assert.deepEqual(toEnd.prepend, ['A,1,X', 'C,3,X'])
  assert.deepEqual(toEnd.append, ['D,4,X', 'B,2,X'])
  const toStart = placeRule(OWN, 'D,44,X', 'prepend', {
    position: 'append',
    rule: 'D,4,X',
  })
  assert.deepEqual(toStart.prepend, ['D,44,X', ...OWN.prepend])
  assert.deepEqual(toStart.append, [])
})

test('исходные списки не меняются', () => {
  const own = { prepend: ['A,1,X'], append: ['D,4,X'] }
  placeRule(own, 'B,2,X', 'prepend', { position: 'prepend', rule: 'A,1,X' })
  placeRule(own, 'B,2,X', 'append', null)
  assert.deepEqual(own, { prepend: ['A,1,X'], append: ['D,4,X'] })
})

test('изменяемого правила больше нет в списке — встаёт как новое', () => {
  const next = placeRule(OWN, 'E,5,X', 'append', {
    position: 'append',
    rule: 'Z,0,X',
  })
  assert.deepEqual(next.append, ['D,4,X', 'E,5,X'])
})
