import { useCallback, useRef, useState } from 'react'

type Counter = { id: string; received_bytes: number }
type TrafficSample = { at: number; rate: number | null }
export type Traffic = { rate: number | null; samples: TrafficSample[]; status: 'connecting' | 'live' | 'paused' | 'reconnecting' }

export const TRAFFIC_INTERVAL_MS = 1000
export const TRAFFIC_WINDOW_MS = 5 * 60_000
const MAX_SAMPLE_GAP_MS = 10_000
const initialTraffic = (): Traffic => ({ rate: null, samples: [], status: 'connecting' })

export function useTraffic() {
  const previous = useRef<{ at: number; counters: Map<string, number> } | null>(null)
  const [traffic, setTraffic] = useState<Traffic>(initialTraffic)

  const sample = useCallback((peers: Counter[]) => {
    const at = performance.now()
    const before = previous.current
    if (before && at - before.at < TRAFFIC_INTERVAL_MS / 2) return
    const counters = new Map(peers.map(peer => [peer.id, peer.received_bytes]))
    let rate: number | null = null
    if (before && at > before.at && at - before.at <= MAX_SAMPLE_GAP_MS) {
      let bytes = 0, comparable = 0
      for (const [id, value] of counters) {
        const old = before.counters.get(id)
        if (old !== undefined && value >= old) { bytes += value - old; ++comparable }
      }
      if (comparable || counters.size === 0) rate = bytes / ((at - before.at) / 1000)
    }
    previous.current = { at, counters }
    setTraffic(cur => ({ rate, status: 'live', samples: [...cur.samples.filter(p => p.at > at - TRAFFIC_WINDOW_MS), { at, rate }] }))
  }, [])

  const interrupt = useCallback((status: 'paused' | 'reconnecting' | 'connecting', rebaseline = false) => {
    if (rebaseline) previous.current = null
    const cutoff = performance.now() - TRAFFIC_WINDOW_MS
    setTraffic(cur => {
      const samples = cur.samples.filter(p => p.at > cutoff)
      return cur.status === status && samples.length === cur.samples.length ? cur : { ...cur, status, samples }
    })
  }, [])

  const reset = useCallback(() => {
    previous.current = null
    setTraffic(initialTraffic())
  }, [])

  return { traffic, sample, interrupt, reset }
}
