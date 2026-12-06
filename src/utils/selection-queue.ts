export interface SelectionQueue<T> {
  pending: Map<string, T>
  running: boolean
}

export const newSelectionQueue = <T>(): SelectionQueue<T> => ({
  pending: new Map(),
  running: false,
})

export const enqueueSelection = <T>(
  queue: SelectionQueue<T>,
  group: string,
  request: T,
  run: (request: T) => Promise<void>,
) => {
  queue.pending.set(group, request)
  void drainSelections(queue, run)
}

const drainSelections = async <T>(
  queue: SelectionQueue<T>,
  run: (request: T) => Promise<void>,
): Promise<void> => {
  if (queue.running) return
  queue.running = true

  try {
    for (const [group, request] of queue.pending) {
      queue.pending.delete(group)
      await run(request)
    }
  } finally {
    queue.running = false
    if (queue.pending.size) {
      void drainSelections(queue, run)
    }
  }
}
