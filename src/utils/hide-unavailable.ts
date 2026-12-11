import { failedDelay } from './delay-color.ts'

/** Узлы без не ответивших на проверку; выбранный в группе остаётся всегда. */
export const withoutUnavailable = <T extends { name: string }>(
  proxies: T[],
  selected: string | undefined,
  delayOf: (proxy: T) => number,
) =>
  proxies.filter(
    (proxy) => proxy.name === selected || !failedDelay(delayOf(proxy)),
  )
