export type ConnectionRuleKind = 'domain' | 'ip' | 'process'

interface ConnectionFacts {
  metadata: { host?: string; destinationIP?: string; process?: string }
  chains: string[]
}

const isIpText = (value: string) =>
  value.includes(':') || /^\d{1,3}(\.\d{1,3}){3}$/.test(value)

/**
 * Готовые правила по соединению: по домену, адресу и программе — что из
 * этого у соединения есть. Направление — то, куда соединение ушло сейчас.
 */
export const connectionRules = (
  { metadata, chains }: ConnectionFacts,
  globalMode = false,
) => {
  // В глобальном режиме последнее звено — GLOBAL, а правило ведёт в то,
  // что в нём выбрано.
  const route =
    globalMode && chains.at(-1) === 'GLOBAL' ? chains.slice(0, -1) : chains
  const policy = route.at(-1) || 'DIRECT'
  const rules: { kind: ConnectionRuleKind; value: string; rule: string }[] = []
  const add = (kind: ConnectionRuleKind, type: string, value: string) => {
    // Запятая разорвала бы правило на поля, а пробелы по краям ядро срезает.
    if (
      value &&
      !value.includes(',') &&
      !policy.includes(',') &&
      policy === policy.trim()
    ) {
      rules.push({ kind, value, rule: `${type},${value},${policy}` })
    }
  }
  const host = metadata.host?.trim() ?? ''
  if (!isIpText(host)) add('domain', 'DOMAIN', host)
  const ip = metadata.destinationIP?.trim() ?? ''
  if (ip.includes(':')) add('ip', 'IP-CIDR6', `${ip}/128`)
  else if (ip) add('ip', 'IP-CIDR', `${ip}/32`)
  add('process', 'PROCESS-NAME', metadata.process?.trim() ?? '')
  return rules
}
