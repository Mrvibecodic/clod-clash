import { type OwnRules, type RuleEdit, splitRule } from './rule-edit.ts'

const RULE_CODES: Record<string, string> = {
  Domain: 'DOMAIN',
  DomainSuffix: 'DOMAIN-SUFFIX',
  DomainKeyword: 'DOMAIN-KEYWORD',
  DomainRegex: 'DOMAIN-REGEX',
  DomainWildcard: 'DOMAIN-WILDCARD',
  GeoSite: 'GEOSITE',
  GeoIP: 'GEOIP',
  SrcGeoIP: 'SRC-GEOIP',
  IPASN: 'IP-ASN',
  SrcIPASN: 'SRC-IP-ASN',
  IPCIDR: 'IP-CIDR',
  SrcIPCIDR: 'SRC-IP-CIDR',
  IPSuffix: 'IP-SUFFIX',
  SrcIPSuffix: 'SRC-IP-SUFFIX',
  SrcPort: 'SRC-PORT',
  DstPort: 'DST-PORT',
  InPort: 'IN-PORT',
  DSCP: 'DSCP',
  InUser: 'IN-USER',
  InName: 'IN-NAME',
  InType: 'IN-TYPE',
  ProcessName: 'PROCESS-NAME',
  ProcessPath: 'PROCESS-PATH',
  ProcessNameRegex: 'PROCESS-NAME-REGEX',
  ProcessPathRegex: 'PROCESS-PATH-REGEX',
  ProcessNameWildcard: 'PROCESS-NAME-WILDCARD',
  ProcessPathWildcard: 'PROCESS-PATH-WILDCARD',
  Match: 'MATCH',
  RuleSet: 'RULE-SET',
  Network: 'NETWORK',
  Uid: 'UID',
  SubRules: 'SUB-RULE',
  AND: 'AND',
  OR: 'OR',
  NOT: 'NOT',
}

/** Ядро отдаёт тип правила своим именем (`DomainSuffix`); на экране он тот
 *  же, что пишется в подписке (`DOMAIN-SUFFIX`). Незнакомый — как есть. */
export const ruleCode = (coreType: string) => RULE_CODES[coreType] ?? coreType

// IPv6-диапазон ядро не отличает от IPv4.
const configCode = (type: string) => {
  const code = type.toUpperCase()
  return code === 'IP-CIDR6' ? 'IP-CIDR' : code
}

// Значение этих типов ядро переписывает по-своему (адрес сети, разбор
// логики) — сверять его со строкой из файла нельзя.
const REWRITTEN = new Set([
  'IP-CIDR',
  'SRC-IP-CIDR',
  'IP-SUFFIX',
  'SRC-IP-SUFFIX',
  'AND',
  'OR',
  'NOT',
  'SUB-RULE',
  'MATCH',
])

interface CoreRule {
  type: string
  payload: string
  proxy: string
}

// С флажком src ядро сверяет адрес источника и меняет тип правила.
const WITH_SRC: Record<string, string> = {
  'IP-CIDR': 'SRC-IP-CIDR',
  'IP-SUFFIX': 'SRC-IP-SUFFIX',
  'IP-ASN': 'SRC-IP-ASN',
  GEOIP: 'SRC-GEOIP',
}

const sameRule = (core: CoreRule, raw: string) => {
  const own = splitRule(raw)
  const plain = configCode(own.type)
  const code = own.flags.includes('src') ? (WITH_SRC[plain] ?? plain) : plain
  return (
    ruleCode(core.type) === code &&
    core.proxy === own.policy &&
    (REWRITTEN.has(code) ||
      core.payload.toLowerCase() === own.content.toLowerCase())
  )
}

const strings = (value: unknown) =>
  Array.isArray(value)
    ? value.filter((item): item is string => typeof item === 'string')
    : []

/** Свои правила из разобранного файла правил подписки. */
export const ownRulesOf = (doc: unknown): OwnRules => {
  const seq =
    doc && typeof doc === 'object' ? (doc as Record<string, unknown>) : {}
  return { prepend: strings(seq.prepend), append: strings(seq.append) }
}

/**
 * Какие строки списка ядра — свои правила человека. Свои стоят первыми и
 * последними; блок признаётся своим, только если совпал целиком, — иначе
 * между ними что-то вставлено или выброшено, и метка соврала бы.
 */
export const ownRuleRows = (core: CoreRule[], own: OwnRules) => {
  const rows = new Map<number, RuleEdit>()
  const head =
    own.prepend.length <= core.length &&
    own.prepend.every((raw, i) => sameRule(core[i], raw))
      ? own.prepend.length
      : 0
  for (let i = 0; i < head; i++) {
    rows.set(i, { position: 'prepend', rule: own.prepend[i] })
  }
  const tail = core.length - own.append.length
  if (
    tail >= head &&
    own.append.every((raw, i) => sameRule(core[tail + i], raw))
  ) {
    own.append.forEach((rule, i) => {
      rows.set(tail + i, { position: 'append', rule })
    })
  }
  return rows
}
