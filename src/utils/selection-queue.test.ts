import assert from 'node:assert/strict'
import { describe, it } from 'node:test'

import { enqueueSelection, newSelectionQueue } from './selection-queue.ts'

const gate = () => {
  let open = () => {}
  const opened = new Promise<void>((resolve) => {
    open = resolve
  })
  return { open, opened }
}

const settle = () => new Promise((resolve) => setTimeout(resolve, 0))

describe('очередь выбора узлов', () => {
  it('не теряет выбор в другой группе, пока выполняется предыдущий', async () => {
    const queue = newSelectionQueue<string>()
    const done: string[] = []
    const first = gate()
    const run = async (pick: string) => {
      if (pick === 'A:1') await first.opened
      done.push(pick)
    }

    enqueueSelection(queue, 'A', 'A:1', run)
    enqueueSelection(queue, 'B', 'B:1', run)
    enqueueSelection(queue, 'C', 'C:1', run)
    first.open()
    await settle()

    assert.deepEqual(done, ['A:1', 'B:1', 'C:1'])
  })

  it('в одной группе выполняет только последний выбор', async () => {
    const queue = newSelectionQueue<string>()
    const done: string[] = []
    const first = gate()
    const run = async (pick: string) => {
      if (pick === 'A:1') await first.opened
      done.push(pick)
    }

    enqueueSelection(queue, 'A', 'A:1', run)
    enqueueSelection(queue, 'B', 'B:1', run)
    enqueueSelection(queue, 'B', 'B:2', run)
    enqueueSelection(queue, 'A', 'A:3', run)
    first.open()
    await settle()

    assert.deepEqual(done, ['A:1', 'B:2', 'A:3'])
  })
})
