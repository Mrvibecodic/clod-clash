// Расшифровка меток xn-- по RFC 3492 (Punycode).
const BASE = 36
const T_MIN = 1
const T_MAX = 26
const SKEW = 38
const DAMP = 700

const adapt = (delta: number, points: number, first: boolean) => {
  let d = first ? Math.floor(delta / DAMP) : delta >> 1
  d += Math.floor(d / points)
  let k = 0
  while (d > ((BASE - T_MIN) * T_MAX) >> 1) {
    d = Math.floor(d / (BASE - T_MIN))
    k += BASE
  }
  return k + Math.floor(((BASE - T_MIN + 1) * d) / (d + SKEW))
}

const digitOf = (code: number) =>
  code >= 48 && code <= 57
    ? code - 22
    : code >= 65 && code <= 90
      ? code - 65
      : code >= 97 && code <= 122
        ? code - 97
        : BASE

/** Метка без `xn--` в Юникоде; `null` — запись испорчена. */
const decodeLabel = (input: string): string | null => {
  const output: number[] = []
  const dash = input.lastIndexOf('-')
  for (let j = 0; j < Math.max(dash, 0); j++) {
    if (input.charCodeAt(j) >= 0x80) return null
    output.push(input.charCodeAt(j))
  }
  let n = 128
  let bias = 72
  let i = 0
  for (let pos = dash > 0 ? dash + 1 : 0; pos < input.length; ) {
    const oldI = i
    for (let w = 1, k = BASE; ; k += BASE) {
      if (pos >= input.length) return null
      const digit = digitOf(input.charCodeAt(pos++))
      if (digit >= BASE) return null
      i += digit * w
      const t = k <= bias ? T_MIN : k >= bias + T_MAX ? T_MAX : k - bias
      if (digit < t) break
      w *= BASE - t
      if (i > 0x10ffff * 64) return null
    }
    const points = output.length + 1
    bias = adapt(i - oldI, points, oldI === 0)
    n += Math.floor(i / points)
    i %= points
    if (n > 0x10ffff) return null
    output.splice(i++, 0, n)
  }
  return String.fromCodePoint(...output)
}

const MAX_LABEL = 63
const CYRILLIC_LABEL = /^[\p{Script=Cyrillic}\d-]+$/u

/**
 * Домен для показа: кириллический (.рф и другие кириллические зоны) —
 * по-русски, остальное как есть. Метки чужих письменностей и смесь
 * алфавитов не расшифровываются, чтобы поддельный адрес не выглядел
 * настоящим.
 */
export const hostForDisplay = (host: string) => {
  const labels = host.split('.')
  if (!labels.at(-1)?.toLowerCase().startsWith('xn--')) return host
  const shown: string[] = []
  for (const label of labels) {
    if (!label.toLowerCase().startsWith('xn--')) {
      shown.push(label)
      continue
    }
    if (label.length > MAX_LABEL) return host
    const decoded = decodeLabel(label.slice(4))
    if (!decoded || !CYRILLIC_LABEL.test(decoded)) return host
    shown.push(decoded)
  }
  return shown.join('.')
}
