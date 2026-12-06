import type { TranslationKey } from '@/types/generated/i18n-keys'
import getSystem from '@/utils/get-system'
import { isValidIpCidr } from '@/utils/network'
import { ruleForm } from '@/utils/rule-edit'
import { isNetwork, isPortList, normalizeNetwork } from '@/utils/rule-values'

type RuleGroup =
  | 'domain'
  | 'ip'
  | 'source'
  | 'port'
  | 'process'
  | 'inbound'
  | 'logic'
  | 'other'

// Порядок — по группам: список типов показывает их с заголовками групп.
export const RULE_TYPES: {
  name: string
  group: RuleGroup
  required?: boolean
  example?: string
  noResolve?: boolean
  validator?: (value: string) => boolean
  invalidKey?: TranslationKey
  normalize?: (value: string) => string
}[] = [
  {
    name: 'DOMAIN',
    group: 'domain',
    example: 'example.com',
  },
  {
    name: 'DOMAIN-SUFFIX',
    group: 'domain',
    example: 'example.com',
  },
  {
    name: 'DOMAIN-KEYWORD',
    group: 'domain',
    example: 'example',
  },
  {
    name: 'DOMAIN-REGEX',
    group: 'domain',
    example: 'example.*',
  },
  {
    name: 'GEOSITE',
    group: 'domain',
    example: 'youtube',
  },
  {
    name: 'IP-CIDR',
    group: 'ip',
    example: '127.0.0.0/8',
    noResolve: true,
    validator: isValidIpCidr,
  },
  {
    name: 'IP-CIDR6',
    group: 'ip',
    example: '2620:0:2d0:200::7/32',
    noResolve: true,
    validator: isValidIpCidr,
  },
  {
    name: 'IP-SUFFIX',
    group: 'ip',
    example: '8.8.8.8/24',
    noResolve: true,
    validator: isValidIpCidr,
  },
  {
    name: 'IP-ASN',
    group: 'ip',
    example: '13335',
    noResolve: true,
    validator: (value) => (+value ? true : false),
  },
  {
    name: 'GEOIP',
    group: 'ip',
    example: 'CN',
    noResolve: true,
  },
  {
    name: 'SRC-IP-CIDR',
    group: 'source',
    example: '192.168.1.201/32',
    validator: isValidIpCidr,
  },
  {
    name: 'SRC-IP-SUFFIX',
    group: 'source',
    example: '192.168.1.201/8',
    validator: isValidIpCidr,
  },
  {
    name: 'SRC-IP-ASN',
    group: 'source',
    example: '9808',
    validator: (value) => (+value ? true : false),
  },
  {
    name: 'SRC-GEOIP',
    group: 'source',
    example: 'CN',
  },
  {
    name: 'SRC-PORT',
    group: 'source',
    example: '7777',
    validator: isPortList,
    invalidKey: 'rules.modals.editor.form.validation.invalidPort',
  },
  {
    name: 'DST-PORT',
    group: 'port',
    example: '80',
    validator: isPortList,
    invalidKey: 'rules.modals.editor.form.validation.invalidPort',
  },
  {
    name: 'IN-PORT',
    group: 'port',
    example: '7897',
    validator: isPortList,
    invalidKey: 'rules.modals.editor.form.validation.invalidPort',
  },
  {
    name: 'NETWORK',
    group: 'port',
    example: 'udp',
    validator: isNetwork,
    normalize: normalizeNetwork,
  },
  {
    name: 'DSCP',
    group: 'port',
    example: '4',
  },
  {
    name: 'PROCESS-NAME',
    group: 'process',
    example: getSystem() === 'windows' ? 'chrome.exe' : 'curl',
  },
  {
    name: 'PROCESS-PATH',
    group: 'process',
    example:
      getSystem() === 'windows'
        ? 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe'
        : '/usr/bin/wget',
  },
  {
    name: 'PROCESS-NAME-REGEX',
    group: 'process',
    example: '.*telegram.*',
  },
  {
    name: 'PROCESS-PATH-REGEX',
    group: 'process',
    example:
      getSystem() === 'windows' ? '(?i).*Application\\chrome.*' : '.*bin/wget',
  },
  {
    name: 'UID',
    group: 'process',
    example: '1001',
    validator: (value) => (+value ? true : false),
  },
  {
    name: 'IN-TYPE',
    group: 'inbound',
    example: 'SOCKS/HTTP',
  },
  {
    name: 'IN-USER',
    group: 'inbound',
    example: 'mihomo',
  },
  {
    name: 'IN-NAME',
    group: 'inbound',
    example: 'ss',
  },
  {
    name: 'RULE-SET',
    group: 'logic',
    example: 'providername',
    noResolve: true,
  },
  {
    name: 'SUB-RULE',
    group: 'logic',
    example: '(NETWORK,tcp)',
  },
  {
    name: 'AND',
    group: 'logic',
    example: '((DOMAIN,baidu.com),(NETWORK,UDP))',
  },
  {
    name: 'OR',
    group: 'logic',
    example: '((NETWORK,UDP),(DOMAIN,baidu.com))',
  },
  {
    name: 'NOT',
    group: 'logic',
    example: '((DOMAIN,baidu.com))',
  },
  {
    name: 'MATCH',
    group: 'other',
    required: false,
  },
]

/** Своё правило, которое форма откроет без потерь. */
export const isEditableRule = (raw: string) =>
  ruleForm(raw, RULE_TYPES) !== null
