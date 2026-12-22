import { type NewYearPalette, SPARK, tenths } from './palette'

export interface Star {
  x: number
  y: number
  r: number
  alpha: number
}

export interface Spark {
  x: number
  y: number
  scale: number
  twinkle?: number
}

export const Stars = ({
  stars,
  sparks,
  palette,
  stretch = 1,
}: {
  stars: readonly Star[]
  sparks: readonly Spark[]
  palette: NewYearPalette
  stretch?: number
}) => (
  <>
    {stars.map((star) => (
      <circle
        key={`${star.x}:${star.y}`}
        cx={star.x * stretch}
        cy={star.y}
        r={star.r}
        fill={palette.star}
        opacity={star.alpha}
      />
    ))}
    {sparks.map((spark) => (
      <path
        key={`${spark.x}:${spark.y}`}
        d={SPARK}
        fill={palette.spark}
        transform={`translate(${spark.x * stretch} ${spark.y}) scale(${spark.scale})`}
        className={spark.twinkle === undefined ? undefined : 'clod-ny-spark'}
        style={
          spark.twinkle === undefined
            ? undefined
            : { animationDelay: `${-tenths((spark.twinkle * 2.1) / 1.96)}s` }
        }
      />
    ))}
  </>
)
