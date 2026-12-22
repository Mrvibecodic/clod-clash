import { Box } from '@mui/material'
import { useSize } from 'ahooks'
import { useId, useRef } from 'react'

import hatUrl from '@/assets/image/new-year-hat.svg'

import { tenths, useNewYearPalette } from './palette'
import { type Spark, type Star, Stars } from './stars'

const STEP = 33

export const Garland = () => {
  const palette = useNewYearPalette()
  const ref = useRef<HTMLDivElement>(null)
  const width = useSize(ref)?.width ?? 0
  if (!palette) return null

  const count = Math.max(1, Math.floor((width - 50) / STEP) + 1)
  const start = (width - (count - 1) * STEP) / 2
  let x = start - STEP
  while (x > 0) x -= STEP * 2
  let wire = `M${x} 1`
  while (x < width + STEP) {
    wire += ` Q${x + STEP} 7 ${x + STEP * 2} 1`
    x += STEP * 2
  }

  return (
    <Box
      ref={ref}
      aria-hidden
      data-new-year=""
      sx={{
        position: 'absolute',
        top: 0,
        left: 0,
        right: 0,
        height: 16,
        overflow: 'hidden',
        pointerEvents: 'none',
        zIndex: -1,
      }}
    >
      {width > 0 ? (
        <svg width={width} height={16}>
          <path
            d={wire}
            stroke={palette.wire}
            strokeOpacity={0.55}
            strokeWidth={1.2}
            fill="none"
          />
          {Array.from({ length: count }, (_, k) => {
            const cx = start + STEP * k
            const cy = (k % 2 === 0 ? 4 : 1) + 4
            const color = palette.bulbs[k % palette.bulbs.length]
            return (
              <g
                key={k}
                className="clod-ny-bulb"
                style={{ animationDelay: `${-tenths((k * 1.6) / 2.24)}s` }}
              >
                <circle cx={cx} cy={cy} r={4.5} fill={color} opacity={0.3} />
                <ellipse cx={cx} cy={cy} rx={2.5} ry={3.5} fill={color} />
              </g>
            )
          })}
        </svg>
      ) : null}
    </Box>
  )
}

const CAPS = {
  banner:
    'M0 14 C 6 6 18 4 28 9 C 40 2 60 3 72 9 C 86 3 104 4 116 10 C 130 4 150 2 164 9 C 178 4 196 4 208 10 C 222 3 244 3 258 9 C 272 4 292 5 304 10 C 318 4 340 4 352 9 C 360 6 366 9 368 14 C 340 12 300 13 260 12 C 200 13 120 12 60 13 C 30 12 10 13 0 14 Z',
  card: 'M0 14 C 10 7 26 5 40 10 C 56 4 80 4 96 10 C 116 5 142 5 158 11 C 176 6 206 5 224 10 C 246 4 272 4 290 10 C 310 5 336 6 352 10 C 360 8 366 10 368 14 C 300 12 200 13 100 12 C 50 13 20 12 0 14 Z',
} as const

export const SnowCap = ({
  kind,
  border = 0,
}: {
  kind: keyof typeof CAPS
  border?: number
}) => {
  const palette = useNewYearPalette()
  const clipId = useId()
  if (!palette) return null
  const shape = CAPS[kind]
  return (
    <svg
      aria-hidden
      data-new-year=""
      viewBox="0 0 368 17"
      preserveAspectRatio="none"
      style={{
        position: 'absolute',
        left: 6 - border,
        top: -9 - border,
        width: `calc(100% + ${2 * border - 12}px)`,
        height: 17,
        overflow: 'visible',
        pointerEvents: 'none',
      }}
    >
      <clipPath id={clipId}>
        <rect x={-10} y={-10} width={388} height={19} />
      </clipPath>
      <g clipPath={`url(#${clipId})`}>
        <path d={shape} fill={palette.capShadow} transform="translate(0 1)" />
        {palette.twilight ? (
          <path
            d={shape}
            fill="none"
            stroke={palette.capShadow}
            strokeOpacity={0.6}
            strokeWidth={0.6}
            vectorEffect="non-scaling-stroke"
          />
        ) : null}
      </g>
      <path d={shape} fill={palette.snowCap} />
    </svg>
  )
}

const BUTTON_STARS: readonly Star[] = [
  { x: -178, y: -65, r: 1.3, alpha: 0.7 },
  { x: -142, y: -31, r: 1, alpha: 0.5 },
  { x: -96, y: -75, r: 1.2, alpha: 0.6 },
  { x: -164, y: 27, r: 1.4, alpha: 0.8 },
  { x: -110, y: 57, r: 1, alpha: 0.45 },
  { x: -78, y: -3, r: 0.9, alpha: 0.5 },
  { x: -186, y: 83, r: 1, alpha: 0.5 },
  { x: 94, y: -75, r: 1, alpha: 0.5 },
  { x: 146, y: -49, r: 1.4, alpha: 0.8 },
  { x: 182, y: -9, r: 1, alpha: 0.5 },
  { x: 112, y: 31, r: 1.2, alpha: 0.6 },
  { x: 170, y: 65, r: 1, alpha: 0.45 },
  { x: 132, y: -3, r: 0.9, alpha: 0.5 },
  { x: 190, y: -69, r: 1.1, alpha: 0.6 },
]

const BUTTON_SPARKS: readonly Spark[] = [
  { x: -130, y: -53, scale: 0.9, twinkle: 0 },
  { x: -88, y: 41, scale: 0.7 },
  { x: -170, y: -11, scale: 0.6, twinkle: 1 },
  { x: 160, y: 17, scale: 0.9, twinkle: 2 },
  { x: 112, y: -39, scale: 0.6 },
  { x: 190, y: 49, scale: 0.7, twinkle: 3 },
]

const DRAWN_FOR = 134
const STARS_REACH = 190
const STARS_MARGIN = 8

export const ButtonStars = ({ size }: { size: number }) => {
  const palette = useNewYearPalette()
  const ref = useRef<SVGSVGElement>(null)
  const column = useSize(() => ref.current?.parentElement?.parentElement)
  if (!palette) return null
  const k = size / DRAWN_FOR
  const room = column ? (column.width / 2 - STARS_MARGIN) / STARS_REACH : k
  return (
    <svg
      ref={ref}
      aria-hidden
      data-new-year=""
      width={1}
      height={1}
      style={{
        position: 'absolute',
        left: '50%',
        top: size / 2,
        zIndex: -1,
        overflow: 'visible',
        pointerEvents: 'none',
      }}
    >
      <g transform={`scale(${Math.min(k, room)} ${k})`}>
        <Stars stars={BUTTON_STARS} sparks={BUTTON_SPARKS} palette={palette} />
      </g>
    </svg>
  )
}

export const ButtonHat = ({
  size,
  border,
}: {
  size: number
  border: number
}) => {
  const palette = useNewYearPalette()
  if (!palette) return null
  const k = size / DRAWN_FOR
  return (
    <Box
      component="img"
      src={hatUrl}
      alt=""
      aria-hidden
      draggable={false}
      sx={{
        position: 'absolute',
        left: -2 * k - border,
        top: -12 * k - border,
        width: 162 * k,
        height: 78 * k,
        pointerEvents: 'none',
        userSelect: 'none',
      }}
    />
  )
}
