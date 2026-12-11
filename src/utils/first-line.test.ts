import assert from 'node:assert/strict'
import { describe, it } from 'node:test'

import { firstLine } from './first-line.ts'

describe('ссылка из буфера', () => {
  it('берёт первую непустую строку без пробелов по краям', () => {
    assert.equal(
      firstLine('  https://example.com/sub  '),
      'https://example.com/sub',
    )
    assert.equal(
      firstLine('\r\n\n https://example.com/a\r\nhttps://example.com/b'),
      'https://example.com/a',
    )
  })

  it('пустой буфер — пустая строка', () => {
    assert.equal(firstLine(''), '')
    assert.equal(firstLine(' \n\t\n'), '')
  })
})
