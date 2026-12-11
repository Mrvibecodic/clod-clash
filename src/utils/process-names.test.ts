import assert from 'node:assert/strict'
import { describe, it } from 'node:test'

import { processNames } from './process-names.ts'

const conn = (process: string) => ({ metadata: { process } })

describe('программы из соединений', () => {
  it('без пустых и повторов, по алфавиту без учёта регистра', () => {
    assert.deepEqual(
      processNames([
        conn('telegram.exe'),
        conn(''),
        conn('Chrome.exe'),
        conn(' telegram.exe '),
        conn('curl'),
      ]),
      ['Chrome.exe', 'curl', 'telegram.exe'],
    )
  })

  it('соединений нет — список пуст', () => {
    assert.deepEqual(processNames([]), [])
  })
})
