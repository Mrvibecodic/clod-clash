export type RulePosition = 'prepend' | 'append'

export interface RuleShape {
  name: string
  required?: boolean
  noResolve?: boolean
  normalize?: (value: string) => string
}

export interface RuleParts {
  type: string
  content: string
  policy: string
  noResolve: boolean
  /** Флажки после политики, кроме no-resolve (`src`). */
  flags: string[]
}

export interface OwnRules {
  prepend: string[]
  append: string[]
}

export interface RuleEdit {
  position: RulePosition
  rule: string
}

const NO_RESOLVE = ',no-resolve'
// Значение этих типов может содержать запятые: политика у них — последнее
// поле, флажков нет. У остальных политика — третье поле, дальше флажки.
const COMMA_VALUE_TYPES = new Set([
  'NOT',
  'OR',
  'AND',
  'SUB-RULE',
  'DOMAIN-REGEX',
  'PROCESS-NAME-REGEX',
  'PROCESS-PATH-REGEX',
])

/** Правило делится так же, как его делит ядро. */
export const splitRule = (raw: string): RuleParts => {
  const item = raw.split(',').map((field) => field.trim())
  const type = item[0]
  const code = type.toUpperCase()
  let content = ''
  let policy = ''
  let params: string[] = []
  if (item.length > 1) {
    if (code === 'MATCH') {
      policy = item[1]
    } else if (COMMA_VALUE_TYPES.has(code)) {
      policy = item[item.length - 1]
      content = item.slice(1, -1).join(',')
    } else {
      content = item[1]
      policy = item[2] ?? ''
      params = item.slice(3)
    }
  }
  return {
    type,
    content,
    policy,
    noResolve: params.includes('no-resolve'),
    flags: params.filter((param) => param !== 'no-resolve'),
  }
}

export const ruleValue = (shape: RuleShape, content: string) =>
  shape.normalize ? shape.normalize(content.trim()) : content.trim()

export const buildRule = (
  shape: RuleShape,
  content: string,
  policy: string,
  noResolve: boolean,
) => {
  const value = ruleValue(shape, content)
  const required = shape.required ?? true
  return `${shape.name}${required && value ? ',' + value : ''},${policy}${
    shape.noResolve && noResolve ? NO_RESOLVE : ''
  }`
}

/** Форма, из которой правило собирается обратно слово в слово, иначе `null`:
 *  правку, которая молча меняет запись, форма не открывает. */
export const ruleForm = <T extends RuleShape>(raw: string, shapes: T[]) => {
  const parts = splitRule(raw)
  const shape = shapes.find((item) => item.name === parts.type)
  if (!shape) return null
  if (buildRule(shape, parts.content, parts.policy, parts.noResolve) !== raw) {
    return null
  }
  return { shape, ...parts }
}

const isEdited = (editing: RuleEdit | null, at: RulePosition, rule: string) =>
  editing?.position === at && editing.rule === rule

/** Дубль — такое же правило в любом из списков, кроме самого изменяемого. */
export const isDuplicateRule = (
  own: OwnRules,
  rule: string,
  editing: RuleEdit | null,
) =>
  (own.prepend.includes(rule) && !isEdited(editing, 'prepend', rule)) ||
  (own.append.includes(rule) && !isEdited(editing, 'append', rule))

/** Новое правило — в начало или в конец; изменённое остаётся на своём месте,
 *  а при смене места переезжает туда же, куда встало бы новое. */
export const placeRule = (
  own: OwnRules,
  rule: string,
  position: RulePosition,
  editing: RuleEdit | null,
): OwnRules => {
  const lists = { prepend: [...own.prepend], append: [...own.append] }
  const at = editing ? lists[editing.position].indexOf(editing.rule) : -1
  if (editing && at >= 0) {
    if (editing.position === position) {
      lists[position][at] = rule
      return lists
    }
    lists[editing.position].splice(at, 1)
  }
  if (position === 'prepend') lists.prepend.unshift(rule)
  else lists.append.push(rule)
  return lists
}
