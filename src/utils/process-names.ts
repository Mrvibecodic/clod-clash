/** Имена программ из соединений: без пустых и повторов, по алфавиту. */
export const processNames = (
  connections: { metadata: { process?: string } }[],
) =>
  [
    ...new Set(
      connections
        .map(({ metadata }) => metadata.process?.trim() ?? '')
        .filter(Boolean),
    ),
  ].sort((a, b) => a.localeCompare(b, undefined, { sensitivity: 'base' }))
