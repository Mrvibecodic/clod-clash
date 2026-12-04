export interface Rect {
  left: number
  top: number
  right: number
  bottom: number
}

export interface Point {
  x: number
  y: number
}

export interface SkyItem {
  box: Rect
  home: Point
  area: Rect
}

const GAP = 8

const hits = (a: Rect, b: Rect) =>
  a.left < b.right + GAP &&
  b.left < a.right + GAP &&
  a.top < b.bottom + GAP &&
  b.top < a.bottom + GAP

const inside = (a: Rect, b: Rect) =>
  a.left >= b.left + GAP &&
  a.right <= b.right - GAP &&
  a.top >= b.top + GAP &&
  a.bottom <= b.bottom - GAP

const at = (box: Rect, p: Point): Rect => ({
  left: p.x + box.left,
  top: p.y + box.top,
  right: p.x + box.right,
  bottom: p.y + box.bottom,
})

const candidates = (item: SkyItem, step: number) => {
  const { area, home } = item
  const homeInside =
    home.x >= area.left &&
    home.x <= area.right &&
    home.y >= area.top &&
    home.y <= area.bottom
  const points: Point[] = homeInside ? [home] : []
  for (let y = area.top; y <= area.bottom; y += step) {
    for (let x = area.left; x <= area.right; x += step) points.push({ x, y })
  }
  const distance = (p: Point) => (p.x - home.x) ** 2 + (p.y - home.y) ** 2
  return points.sort((a, b) => distance(a) - distance(b))
}

export const placeSky = (
  items: readonly SkyItem[],
  obstacles: readonly Rect[],
  blocks: readonly Rect[],
  step = 6,
): (Point | null)[] => {
  const taken = [...obstacles]
  return items.map((item) => {
    const points = candidates(item, step)
    const free = (rect: Rect) => !taken.some((obstacle) => hits(rect, obstacle))
    const open = (p: Point) => {
      const rect = at(item.box, p)
      return free(rect) && !blocks.some((block) => hits(rect, block))
    }
    const covered = (p: Point) => {
      const rect = at(item.box, p)
      return (
        free(rect) &&
        blocks.every((block) => !hits(rect, block) || inside(rect, block))
      )
    }
    const place = points.find(open) ?? points.find(covered)
    if (!place) return null
    taken.push(at(item.box, place))
    return place
  })
}

export const clearOf = (p: Point, obstacles: readonly Rect[], pad = 6) =>
  !obstacles.some(
    (o) =>
      p.x > o.left - pad &&
      p.x < o.right + pad &&
      p.y > o.top - pad &&
      p.y < o.bottom + pad,
  )
