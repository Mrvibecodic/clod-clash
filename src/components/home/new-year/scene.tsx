import { Box } from '@mui/material'
import { useSize } from 'ahooks'
import { type RefObject, useEffect, useId, useRef, useState } from 'react'

import { type NewYearPalette, SPARK } from './palette'
import { clearOf, placeSky, type Point, type Rect } from './sky-place'
import { type Spark, type Star, Stars } from './stars'

const WIDTH = 412
const HEIGHT = 330

const HILLS = [
  'M0 190 C 70 150 140 160 210 182 C 280 204 350 160 412 172 L412 330 L0 330 Z',
  'M0 238 C 90 206 170 216 240 236 C 310 256 370 222 412 228 L412 330 L0 330 Z',
  'M0 286 C 100 262 200 270 280 284 C 340 294 380 280 412 282 L412 330 L0 330 Z',
] as const
const TREE = 'M0 -40 L13 -18 H7 L17 0 H-17 L-7 -18 H-13 Z'
const TREE_SNOW =
  'M0 -40 L6 -30 Q0 -27 -6 -30 Z M-7 -18 H7 L9.5 -13.5 Q0 -10 -9.5 -13.5 Z'
const SLEIGH =
  'M3 13 C 3 7 6 5 10 5 L 12 9 L 30 9 C 33 9 34.5 7 35 4.5 C 37.5 5 38.5 7.5 37.5 10.5 L 35.5 16.5 C 35 18 33.8 19 32 19 L 8 19 C 5 19 3 16.5 3 13 Z M13.5 9 C 13 4.5 15.5 1.6 19 1.6 C 22.2 1.6 24 4 23.6 9 Z M25.6 2.6 C 26 0.2 28.4 -1 30.6 0.2 L 32.6 2.2 L 29.6 2.4 Z M27 6 L 29.6 6 L 30 9 L 26.4 9 Z'
const SLEIGH_LINES =
  'M0 22.5 C 0 25 1.6 26 4 26 L 37 26 C 40 26 42 24 42.6 21.5 M10 19 L 9 26 M 31 19 L 32 26'
const REINS = 'M37 10 C 46 9 56 8 66 7 C 76 6 86 5 96 4 C 106 3 114 2 122 1.5'
const DEER =
  'M25.5 12.5 C 28 10 29.5 7.5 31 5.6 L 34.5 7.4 C 32.5 9.5 30.5 12.5 28.5 15.5 Z M30.2 4.8 C 32.4 3.6 35.5 3.7 37.8 5 C 38.6 5.5 38.4 6.6 37.4 6.7 L 33.6 7.4 Z M8.6 13.4 C 7 12.6 6 11.4 5.6 10.4 C 7.2 10.9 8.4 11.6 9.6 12.6 Z'
const DEER_LEGS =
  'M24.5 18 L 30 21.5 L 33 21 M22.5 18.6 L 26 23.6 M12 18 L 6 20.8 L 3 20 M14 18.6 L 9.5 24'
const DEER_ANTLERS =
  'M31.4 4.6 L 29.6 0.6 M 30.4 2.4 L 28 2.2 M 30 1.4 L 31.2 -0.6 M32.6 4.4 L 33.6 0.4 M 33.2 2 L 35.4 1.2'

const SLEIGH_AT = [226, 74] as const
const TRAIL = [
  [150, 128, 1.1, 0.35],
  [166, 121, 1.4, 0.45],
  [181, 116, 1, 0.5],
  [194, 108, 1.6, 0.6],
  [206, 104, 1.1, 0.7],
  [216, 97, 1.5, 0.8],
] as const
const TRAIL_SPARKS = [
  [174, 110, 0.55],
  [200, 116, 0.45],
] as const
const TREES = [
  [48, 214, 1.05],
  [76, 222, 0.75],
  [360, 196, 1.15],
  [386, 206, 0.8],
  [300, 262, 0.6],
] as const
const DEERS = [
  [56, -10],
  [84, -13],
  [112, -16],
] as const

const SCENE_STARS: readonly Star[] = [
  { x: 60, y: -17, r: 1, alpha: 0.5 },
  { x: 150, y: 15, r: 1.2, alpha: 0.6 },
  { x: 250, y: 0, r: 1, alpha: 0.5 },
  { x: 30, y: 55, r: 1.3, alpha: 0.7 },
  { x: 390, y: -5, r: 1, alpha: 0.45 },
  { x: 110, y: 95, r: 1, alpha: 0.5 },
  { x: 220, y: 75, r: 1.1, alpha: 0.55 },
]
const SCENE_SPARKS: readonly Spark[] = [
  { x: 180, y: 43, scale: 0.7 },
  { x: 60, y: 25, scale: 0.6 },
]

const Deer = ({ color }: { color: string }) => (
  <>
    <ellipse cx={18} cy={15} rx={10} ry={4.6} fill={color} />
    <path d={DEER} fill={color} />
    <path
      d={DEER_LEGS}
      stroke={color}
      strokeWidth={1.5}
      strokeLinecap="round"
      fill="none"
    />
    <path
      d={DEER_ANTLERS}
      stroke={color}
      strokeWidth={1.1}
      strokeLinecap="round"
      fill="none"
    />
  </>
)

const Landscape = ({
  width,
  palette,
}: {
  width: number
  palette: NewYearPalette
}) => {
  const id = useId()
  const k = width / WIDTH
  const x = (value: number) => value * k
  const house = x(176)
  return (
    <svg
      width={width}
      height={HEIGHT}
      style={{ position: 'absolute', left: 0, bottom: 0, overflow: 'visible' }}
    >
      <defs>
        <radialGradient id={`${id}window`}>
          <stop offset="0" stopColor="#FFC86B" stopOpacity={0.35} />
          <stop offset="1" stopColor="#FFC86B" stopOpacity={0} />
        </radialGradient>
      </defs>
      <Stars
        stars={SCENE_STARS}
        sparks={SCENE_SPARKS}
        palette={palette}
        stretch={k}
      />
      <g transform={`scale(${k} 1)`}>
        {HILLS.map((d, i) => (
          <path key={d} d={d} fill={palette.hills[i]} />
        ))}
      </g>
      {TREES.map(([tx, ty, scale]) => (
        <g key={tx} transform={`translate(${x(tx)} ${ty}) scale(${scale})`}>
          <path d={TREE} fill={palette.tree} />
          <path d={TREE_SNOW} fill={palette.treeSnow} opacity={0.85} />
        </g>
      ))}
      <g transform={`translate(${house} 228)`}>
        <path d="M0 0 V-22 L18 -36 L36 -22 V0 Z" fill={palette.house} />
        <path
          d="M-3 -21 L18 -38 L39 -21 L36 -18 L18 -32 L0 -18 Z"
          fill={palette.treeSnow}
          opacity={0.9}
        />
        <rect
          x={12}
          y={-16}
          width={12}
          height={10}
          rx={1.5}
          fill="#FFC86B"
          stroke={palette.house}
          strokeWidth={1.2}
        />
        <path
          d="M18 -16 V-6 M12 -11 H24"
          stroke={palette.house}
          strokeWidth={1.2}
        />
      </g>
      <circle cx={house + 18} cy={217} r={30} fill={`url(#${id}window)`} />
    </svg>
  )
}

const MOON_BOX = { left: -28, top: -28, right: 28, bottom: 28 }
const SLEIGH_BOX = { left: -6, top: -53, right: 146, bottom: 27 }
const OBSTACLES = 'button, input, img, svg, .MuiSwitch-root'

const relative = (r: DOMRect, origin: DOMRect): Rect => ({
  left: r.left - origin.left,
  top: r.top - origin.top,
  right: r.right - origin.left,
  bottom: r.bottom - origin.top,
})

const backdropOf = (style: CSSStyleDeclaration) =>
  style.getPropertyValue('backdrop-filter') ||
  style.getPropertyValue('-webkit-backdrop-filter') ||
  'none'

const blockRects = (page: Element, origin: DOMRect) =>
  Array.from(page.querySelectorAll('*'))
    .filter(
      (element) =>
        element.classList.contains('MuiAlert-root') ||
        backdropOf(getComputedStyle(element)) !== 'none',
    )
    .map((element) => relative(element.getBoundingClientRect(), origin))

const textRects = (page: Element, origin: DOMRect) => {
  const rects: Rect[] = []
  const add = (r: DOMRect) => {
    if (r.width === 0 || r.height === 0) return
    rects.push(relative(r, origin))
  }
  const walker = document.createTreeWalker(page, NodeFilter.SHOW_TEXT)
  const range = document.createRange()
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    if (!node.textContent?.trim()) continue
    range.selectNodeContents(node)
    for (const r of Array.from(range.getClientRects())) add(r)
  }
  for (const element of Array.from(page.querySelectorAll(OBSTACLES))) {
    if (element.closest('[data-new-year]:not(:root)')) continue
    add(element.getBoundingClientRect())
  }
  return rects
}

interface SkyLayout {
  places: (Point | null)[]
  obstacles: Rect[]
}

const useSkyLayout = (ref: RefObject<HTMLDivElement | null>) => {
  const [layout, setLayout] = useState<SkyLayout>({
    places: [null, null],
    obstacles: [],
  })
  useEffect(() => {
    const backdrop = ref.current
    const home = backdrop?.parentElement
    if (!backdrop || !home) return
    let frame = 0
    let settle: ReturnType<typeof setTimeout> | undefined
    const place = () => {
      const page = home.lastElementChild
      if (!page || page === backdrop) return
      const origin = home.getBoundingClientRect()
      const width = origin.width
      const height = origin.height
      const top = height - HEIGHT
      const k = width / WIDTH
      const obstacles = textRects(page, origin)
      const places = placeSky(
        [
          {
            box: MOON_BOX,
            home: { x: 318 * k, y: top + 72 },
            area: {
              left: 30,
              top: 44,
              right: width - 30,
              bottom: height - 200,
            },
          },
          {
            box: SLEIGH_BOX,
            home: { x: 226 * k, y: top + 74 },
            area: {
              left: 8,
              top: 60,
              right: width - 150,
              bottom: height - 140,
            },
          },
        ],
        obstacles,
        blockRects(page, origin),
      )
      setLayout({ places, obstacles })
    }
    const schedule = () => {
      cancelAnimationFrame(frame)
      frame = requestAnimationFrame(place)
    }
    const afterScroll = () => {
      clearTimeout(settle)
      settle = setTimeout(schedule, 250)
    }
    const resize = new ResizeObserver(schedule)
    resize.observe(home)
    const mutations = new MutationObserver((records) => {
      if (records.every((record) => backdrop.contains(record.target))) return
      schedule()
    })
    mutations.observe(home, { childList: true, subtree: true })
    home.addEventListener('scroll', afterScroll, {
      capture: true,
      passive: true,
    })
    void document.fonts?.ready.then(schedule)
    schedule()
    return () => {
      cancelAnimationFrame(frame)
      clearTimeout(settle)
      resize.disconnect()
      mutations.disconnect()
      home.removeEventListener('scroll', afterScroll, { capture: true })
    }
  }, [ref])
  return layout
}

const GLIDE = {
  transition: 'transform 400ms cubic-bezier(0.2, 0, 0, 1)',
  '@media (prefers-reduced-motion: reduce)': { transition: 'none' },
} as const

const Sky = ({
  layout: {
    places: [moon, sleigh],
    obstacles,
  },
  palette,
}: {
  layout: SkyLayout
  palette: NewYearPalette
}) => {
  const trail = (tx: number, ty: number) =>
    sleigh !== null &&
    clearOf(
      {
        x: sleigh.x + tx - SLEIGH_AT[0],
        y: sleigh.y + ty - SLEIGH_AT[1],
      },
      obstacles,
    )
  const id = useId()
  return (
    <svg
      width="100%"
      height="100%"
      style={{ position: 'absolute', inset: 0, overflow: 'visible' }}
    >
      <defs>
        <radialGradient id={`${id}moon`}>
          <stop offset="0" stopColor="#F3EBD2" stopOpacity={0.22} />
          <stop offset="1" stopColor="#F3EBD2" stopOpacity={0} />
        </radialGradient>
      </defs>
      {moon ? (
        <Box
          component="g"
          sx={{ ...GLIDE, transform: `translate(${moon.x}px, ${moon.y}px)` }}
        >
          <circle r={62} fill={`url(#${id}moon)`} />
          <circle r={26} fill={palette.moon} opacity={0.95} />
        </Box>
      ) : null}
      {sleigh ? (
        <Box
          component="g"
          sx={{
            ...GLIDE,
            transform: `translate(${sleigh.x}px, ${sleigh.y}px)`,
          }}
        >
          {TRAIL.filter(([tx, ty]) => trail(tx, ty)).map(
            ([tx, ty, r, alpha]) => (
              <circle
                key={tx}
                cx={tx - SLEIGH_AT[0]}
                cy={ty - SLEIGH_AT[1]}
                r={r}
                fill={palette.trail}
                opacity={alpha}
              />
            ),
          )}
          {TRAIL_SPARKS.filter(([tx, ty]) => trail(tx, ty)).map(
            ([tx, ty, scale]) => (
              <path
                key={tx}
                d={SPARK}
                fill={palette.trail}
                transform={`translate(${tx - SLEIGH_AT[0]} ${ty - SLEIGH_AT[1]}) scale(${scale})`}
              />
            ),
          )}
          <g transform="rotate(-14)">
            <path d={SLEIGH} fill={palette.sleigh} />
            <path
              d={SLEIGH_LINES}
              stroke={palette.sleigh}
              strokeWidth={1.5}
              strokeLinecap="round"
              fill="none"
            />
            <path
              d={REINS}
              stroke={palette.sleigh}
              strokeWidth={0.8}
              fill="none"
            />
            <circle cx={27.5} cy={3.6} r={2.4} fill={palette.sleigh} />
            {DEERS.map(([dx, dy]) => (
              <g key={dx} transform={`translate(${dx} ${dy}) scale(0.78)`}>
                <Deer color={palette.sleigh} />
              </g>
            ))}
          </g>
        </Box>
      ) : null}
    </svg>
  )
}

export const NewYearBackdrop = ({ palette }: { palette: NewYearPalette }) => {
  const ref = useRef<HTMLDivElement>(null)
  const width = useSize(ref)?.width ?? 0
  const sky = useSkyLayout(ref)
  return (
    <Box
      ref={ref}
      aria-hidden
      sx={{
        position: 'absolute',
        inset: 0,
        zIndex: -1,
        overflow: 'hidden',
        pointerEvents: 'none',
        background: `radial-gradient(ellipse 80% 40% at 80% 62%, ${palette.sky}, transparent 70%)`,
      }}
    >
      {palette.twilight ? (
        <Box
          sx={{
            position: 'absolute',
            left: 0,
            right: 0,
            bottom: 0,
            height: HEIGHT - 120,
            background: `linear-gradient(180deg, rgba(${palette.twilight}, 0) 0%, rgba(${palette.twilight}, 0.55) 45%, rgba(${palette.twilight}, 0.75) 100%)`,
          }}
        />
      ) : null}
      {width > 0 ? <Landscape width={width} palette={palette} /> : null}
      <Sky layout={sky} palette={palette} />
    </Box>
  )
}
