import { memo, useEffect, useId, useRef, useState } from 'react'
import { TRAFFIC_INTERVAL_MS, type Traffic } from '../useTraffic'

const WINDOW_MS = 5 * 60_000
const PAD_TOP = 14
const PAD_BOTTOM = 10
const PAD_LEFT = 4
const PAD_RIGHT = 6

const TrafficChart = memo(function TrafficChart({
  traffic,
  formatRate,
}: {
  traffic: Traffic
  formatRate: (rate: number) => string
}) {
  const gradientId = useId()
  const stageRef = useRef<HTMLDivElement>(null)
  const [size, setSize] = useState({ width: 640, height: 260 })
  const [now, setNow] = useState(() => performance.now())

  useEffect(() => {
    const timer = window.setInterval(() => setNow(performance.now()), TRAFFIC_INTERVAL_MS)
    return () => window.clearInterval(timer)
  }, [])

  useEffect(() => {
    const el = stageRef.current
    if (!el) return
    const update = () => {
      const rect = el.getBoundingClientRect()
      if (rect.width > 0 && rect.height > 0) {
        setSize(prev =>
          Math.abs(prev.width - rect.width) < 1 && Math.abs(prev.height - rect.height) < 1
            ? prev
            : { width: Math.round(rect.width), height: Math.round(rect.height) },
        )
      }
    }
    update()
    if (typeof ResizeObserver === 'undefined') return
    const observer = new ResizeObserver(update)
    observer.observe(el)
    return () => observer.disconnect()
  }, [])

  const end = Math.max(now, traffic.samples[traffic.samples.length - 1]?.at ?? 0)
  const start = end - WINDOW_MS
  let peak = 0
  let sum = 0
  let validCount = 0
  for (const point of traffic.samples) {
    if (point.at > start && point.rate !== null) {
      if (point.rate > peak) peak = point.rate
      sum += point.rate
      validCount++
    }
  }
  const average = validCount ? sum / validCount : 0

  // Give a small 12% headroom above peak so spikes don't clip the top edge.
  const yMax = peak > 0 ? peak * 1.12 : 1
  const plotW = Math.max(10, size.width - PAD_LEFT - PAD_RIGHT)
  const plotH = Math.max(10, size.height - PAD_TOP - PAD_BOTTOM)
  const baseY = PAD_TOP + plotH

  const paths: string[] = []
  const areas: string[] = []
  const points: { at: number; x: number; y: number }[] = []
  let line = ''
  let firstX: number | null = null
  let lastX = 0

  const flush = () => {
    if (!line || firstX === null) return
    paths.push(line)
    areas.push(`${line} L${lastX.toFixed(1)},${baseY.toFixed(1)} L${firstX.toFixed(1)},${baseY.toFixed(1)} Z`)
    line = ''
    firstX = null
  }

  for (const point of traffic.samples) {
    if (point.at <= start) continue
    if (point.rate === null) {
      flush()
      continue
    }
    const ratioX = Math.max(0, Math.min(1, (point.at - start) / WINDOW_MS))
    const x = PAD_LEFT + ratioX * plotW
    const y = baseY - (peak > 0 ? (point.rate / yMax) * plotH : 0)
    points.push({ at: point.at, x, y })
    if (firstX === null) firstX = x
    lastX = x
    line += `${line ? ' L' : 'M'}${x.toFixed(1)},${y.toFixed(1)}`
  }
  flush()

  const latest = points[points.length - 1]
  const yTicks = [
    { y: PAD_TOP, label: peak > 0 ? formatRate(yMax) : '' },
    { y: PAD_TOP + plotH * 0.5, label: peak > 0 ? formatRate(yMax * 0.5) : '' },
    { y: baseY, label: '0 B/s' },
  ]

  return (
    <div className="traffic-chart">
      <div className="traffic-summary-bar">
        <div className="traffic-stat">
          <span>Current</span>
          <b className="mono">{traffic.rate === null ? '—' : formatRate(traffic.rate)}</b>
        </div>
        <div className="traffic-stat">
          <span>Peak (5m)</span>
          <b className="mono">{formatRate(peak)}</b>
        </div>
        <div className="traffic-stat">
          <span>Average (5m)</span>
          <b className="mono">{validCount ? formatRate(average) : '—'}</b>
        </div>
      </div>

      <div className="traffic-chart-stage" ref={stageRef}>
        <svg
          width={size.width}
          height={size.height}
          viewBox={`0 0 ${size.width} ${size.height}`}
          role="img"
          aria-label={`Transfer rate over the last 5 minutes. Peak ${formatRate(peak)}.`}
        >
          <defs>
            <linearGradient id={gradientId} x1="0" y1="0" x2="0" y2="1">
              <stop offset="0%" stopColor="#2563eb" stopOpacity="0.2" />
              <stop offset="100%" stopColor="#2563eb" stopOpacity="0.01" />
            </linearGradient>
          </defs>

          {yTicks.map((tick, idx) => (
            <g key={idx}>
              <line
                x1={PAD_LEFT}
                y1={tick.y}
                x2={size.width - PAD_RIGHT}
                y2={tick.y}
                className={idx === yTicks.length - 1 ? 'traffic-axis-line' : 'traffic-grid-line'}
              />
              {tick.label && (
                <text x={size.width - PAD_RIGHT} y={tick.y - 4} textAnchor="end" className="traffic-y-label mono">
                  {tick.label}
                </text>
              )}
            </g>
          ))}

          {areas.map((d, i) => (
            <path key={`a-${i}`} d={d} fill={`url(#${gradientId})`} />
          ))}
          {paths.map((d, i) => (
            <path key={`l-${i}`} d={d} className="traffic-line" />
          ))}

          {points.map(point => (
            <circle key={point.at} cx={point.x} cy={point.y} r="1.5" className="traffic-point" />
          ))}

          {latest && (
            <g className="traffic-latest">
              <circle cx={latest.x} cy={latest.y} r="6" className="traffic-latest-halo" />
              <circle cx={latest.x} cy={latest.y} r="3" className="traffic-latest-dot" />
            </g>
          )}
        </svg>
      </div>

      <div className="traffic-chart-caption mono">
        <span>5m ago</span>
        <span>4m</span>
        <span>3m</span>
        <span>2m</span>
        <span>1m</span>
        <span>Now</span>
      </div>
    </div>
  )
})

export default TrafficChart
