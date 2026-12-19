import { Position, type Connection, type Edge, type Node } from '@xyflow/react'
import type { components } from '../../api/schema'

type Group = components['schemas']['Group']
export type Rule = { from: string; to: string }
export type GroupNode = Node<{ label: string; members: number; internal: boolean }, 'peerGroup'>
export type GroupEdge = Edge<{ bidirectional: boolean }, 'groupLink'>
export const NODE_WIDTH = 184
export const NODE_HEIGHT = 80
export const SIDES = [Position.Top, Position.Right, Position.Bottom, Position.Left]
export const EDGE_STROKE = '#8090a4'
export const EDGE_STROKE_SELECTED = '#2563eb'
const EDGE_DATA_BIDIRECTIONAL = { bidirectional: true }
const EDGE_DATA_ONE_WAY = { bidirectional: false }
export const ruleKey = ({ from, to }: Rule) => JSON.stringify([from, to])
export function readRules(groups: Group[]): Rule[] {
  const ids = new Set(groups.map(g => g.id))
  return groups.flatMap(g => [...new Set(g.allowed_groups ?? [])].filter(to => ids.has(to)).map(to => ({ from: g.id, to })))
}
export function sameRules(a: Rule[], b: Rule[]) {
  const keys = new Set(a.map(ruleKey)), other = new Set(b.map(ruleKey))
  return keys.size === other.size && [...other].every(key => keys.has(key))
}
export function rebaseRules(base: Rule[], draft: Rule[], serverGroups: Group[]): Rule[] {
  const original = new Set(base.map(ruleKey)), desired = new Set(draft.map(ruleKey))
  const removed = new Set([...original].filter(key => !desired.has(key)))
  const ids = new Set(serverGroups.map(group => group.id))
  const additions = draft.filter(rule => !original.has(ruleKey(rule)))
  return [...new Map([...readRules(serverGroups).filter(rule => !removed.has(ruleKey(rule))), ...additions]
    .filter(rule => ids.has(rule.from) && ids.has(rule.to)).map(rule => [ruleKey(rule), rule])).values()]
}
// Loose connections may report source/target by handle type. Policy follows the gesture.
export function connectionEnds(connection: Pick<Connection, 'source' | 'target'>, start: string | null) {
  const from = start ?? connection.source
  return { from, to: from === connection.source ? connection.target : connection.source }
}
export function connectRules(rules: Rule[], from: string, to: string, both: boolean): Rule[] {
  if (from === to) return rules
  const additions = both ? [{ from, to }, { from: to, to: from }] : [{ from, to }]
  return [...new Map([...rules, ...additions].map(rule => [ruleKey(rule), rule])).values()]
}
export function disconnectRules(rules: Rule[], edges: GroupEdge[]): Rule[] {
  return rules.filter(rule => !edges.some(edge =>
    (rule.from === edge.source && rule.to === edge.target) ||
    (edge.data?.bidirectional && rule.from === edge.target && rule.to === edge.source)))
}
export function setLinkDirection(rules: Rule[], edge: GroupEdge, mode: 'forward' | 'both' | 'reverse'): Rule[] {
  const remaining = rules.filter(r => !((r.from === edge.source && r.to === edge.target) || (r.from === edge.target && r.to === edge.source)))
  return mode === 'reverse' ? connectRules(remaining, edge.target, edge.source, false) : connectRules(remaining, edge.source, edge.target, mode === 'both')
}
const COL_STEP = NODE_WIDTH + 104
const ROW_STEP = NODE_HEIGHT + 56
const COMPONENT_GAP = 84

function layoutComponent(
  comp: string[],
  order: Map<string, number>,
  undirected: Map<string, Set<string>>,
  oneWayOut: Map<string, Set<string>>,
  bothPeers: Map<string, Set<string>>,
): string[][] {
  const compSet = new Set(comp)
  const sortedComp = [...comp].sort((a, b) => order.get(a)! - order.get(b)!)
  const hasOneWay = sortedComp.some(id => [...oneWayOut.get(id)!].some(to => compSet.has(to)))

  const rank = new Map<string, number>()

  if (hasOneWay) {
    // Break directed cycles deterministically via DFS starting from lowest in-degree nodes.
    const inDeg = new Map<string, number>(sortedComp.map(id => [id, 0]))
    for (const u of sortedComp) {
      for (const v of oneWayOut.get(u)!) {
        if (compSet.has(v)) inDeg.set(v, (inDeg.get(v) ?? 0) + 1)
      }
    }
    const dfsOrder = [...sortedComp].sort(
      (a, b) => (inDeg.get(a)! - inDeg.get(b)!) || (order.get(a)! - order.get(b)!),
    )
    const state = new Map<string, 0 | 1 | 2>()
    const dagOut = new Map<string, string[]>(sortedComp.map(id => [id, []]))
    const dagIn = new Map<string, number>(sortedComp.map(id => [id, 0]))

    const visit = (u: string) => {
      state.set(u, 1)
      const targets = [...oneWayOut.get(u)!].filter(v => compSet.has(v)).sort((a, b) => order.get(a)! - order.get(b)!)
      for (const v of targets) {
        if (state.get(v) === 1) continue // Skip back-edge in cycle.
        dagOut.get(u)!.push(v)
        dagIn.set(v, dagIn.get(v)! + 1)
        if (!state.get(v)) visit(v)
      }
      state.set(u, 2)
    }
    for (const id of dfsOrder) {
      if (!state.get(id)) visit(id)
    }

    // Longest-path topological layering.
    const queue = sortedComp.filter(id => dagIn.get(id) === 0)
    const remainingIn = new Map(dagIn)
    for (const id of sortedComp) rank.set(id, 0)
    for (let head = 0; head < queue.length; head++) {
      const u = queue[head]
      const nextRank = rank.get(u)! + 1
      for (const v of dagOut.get(u)!) {
        if (nextRank > rank.get(v)!) rank.set(v, nextRank)
        const deg = remainingIn.get(v)! - 1
        remainingIn.set(v, deg)
        if (deg === 0) queue.push(v)
      }
    }

    // Tighten pure sources rightwards so they sit adjacent to their earliest target.
    for (const u of sortedComp) {
      const outs = dagOut.get(u)!
      if (dagIn.get(u) === 0 && outs.length > 0 && bothPeers.get(u)!.size === 0) {
        rank.set(u, Math.min(...outs.map(v => rank.get(v)!)) - 1)
      }
    }

    // Pull nodes connected only via bidirectional links toward their peers' average layer.
    for (let pass = 0; pass < 2; pass++) {
      for (const u of sortedComp) {
        if (dagIn.get(u) === 0 && dagOut.get(u)!.length === 0) {
          const peers = [...bothPeers.get(u)!].filter(p => compSet.has(p))
          if (peers.length) {
            const avg = peers.reduce((sum, p) => sum + rank.get(p)!, 0) / peers.length
            rank.set(u, Math.round(avg))
          }
        }
      }
    }
  } else if (sortedComp.length === 2) {
    rank.set(sortedComp[0], 0)
    rank.set(sortedComp[1], 1)
  } else {
    // Pure bidirectional component: BFS layers from highest-degree hub.
    const hub = [...sortedComp].sort(
      (a, b) => (undirected.get(b)!.size - undirected.get(a)!.size) || (order.get(a)! - order.get(b)!),
    )[0]
    const dist = new Map<string, number>([[hub, 0]])
    const bfs = [hub]
    for (let head = 0; head < bfs.length; head++) {
      const u = bfs[head]
      const neighbors = [...undirected.get(u)!].filter(v => compSet.has(v)).sort((a, b) => order.get(a)! - order.get(b)!)
      for (const v of neighbors) {
        if (!dist.has(v)) {
          dist.set(v, dist.get(u)! + 1)
          bfs.push(v)
        }
      }
    }
    const maxDist = Math.max(...dist.values())
    const leaves = sortedComp.filter(id => id !== hub)
    if (maxDist === 1 && leaves.length >= 3) {
      const isStar = leaves.every(id => undirected.get(id)!.size === 1)
      if (isStar) {
        const split = Math.ceil(leaves.length / 2)
        rank.set(hub, 1)
        leaves.forEach((id, i) => rank.set(id, i < split ? 0 : 2))
      } else {
        const cols = Math.max(2, Math.ceil(Math.sqrt(sortedComp.length)))
        sortedComp.forEach((id, i) => rank.set(id, i % cols))
      }
    } else {
      for (const [id, d] of dist) rank.set(id, d)
    }
  }

  // Group into dense consecutive layers.
  const distinctRanks = [...new Set(rank.values())].sort((a, b) => a - b)
  const layers = distinctRanks.map(r => sortedComp.filter(id => rank.get(id) === r))

  // Minimize edge crossings via alternating barycenter sweeps.
  const sortLayerBy = (layer: string[], adjacent: string[]) => {
    const pos = new Map(adjacent.map((id, idx) => [id, idx]))
    const currentIdx = new Map(layer.map((id, idx) => [id, idx]))
    layer.sort((a, b) => {
      const aNbrs = [...undirected.get(a)!].filter(n => pos.has(n))
      const bNbrs = [...undirected.get(b)!].filter(n => pos.has(n))
      const aScore = aNbrs.length ? aNbrs.reduce((s, n) => s + pos.get(n)!, 0) / aNbrs.length : currentIdx.get(a)!
      const bScore = bNbrs.length ? bNbrs.reduce((s, n) => s + pos.get(n)!, 0) / bNbrs.length : currentIdx.get(b)!
      return aScore - bScore || currentIdx.get(a)! - currentIdx.get(b)!
    })
  }
  for (let sweep = 0; sweep < 4; sweep++) {
    for (let col = 1; col < layers.length; col++) sortLayerBy(layers[col], layers[col - 1])
    for (let col = layers.length - 2; col >= 0; col--) sortLayerBy(layers[col], layers[col + 1])
  }

  return layers
}

export function autoLayout(ids: string[], rules: Rule[] = []): Map<string, { x: number; y: number }> {
  const uniqueIds = [...new Set(ids)]
  if (!uniqueIds.length) return new Map()
  if (uniqueIds.length === 1) return new Map([[uniqueIds[0], { x: -NODE_WIDTH / 2, y: -NODE_HEIGHT / 2 }]])

  const idSet = new Set(uniqueIds)
  const order = new Map(uniqueIds.map((id, i) => [id, i]))
  const undirected = new Map<string, Set<string>>(uniqueIds.map(id => [id, new Set()]))
  const oneWayOut = new Map<string, Set<string>>(uniqueIds.map(id => [id, new Set()]))
  const bothPeers = new Map<string, Set<string>>(uniqueIds.map(id => [id, new Set()]))

  const ruleKeys = new Set(rules.filter(r => r.from !== r.to && idSet.has(r.from) && idSet.has(r.to)).map(ruleKey))
  for (const { from, to } of rules) {
    if (from === to || !idSet.has(from) || !idSet.has(to)) continue
    undirected.get(from)!.add(to)
    undirected.get(to)!.add(from)
    if (ruleKeys.has(ruleKey({ from: to, to: from }))) {
      bothPeers.get(from)!.add(to)
      bothPeers.get(to)!.add(from)
    } else {
      oneWayOut.get(from)!.add(to)
    }
  }

  const isolated: string[] = []
  const visited = new Set<string>()
  const components: string[][] = []

  for (const id of uniqueIds) {
    if (undirected.get(id)!.size === 0) {
      isolated.push(id)
      visited.add(id)
      continue
    }
    if (visited.has(id)) continue
    const comp: string[] = []
    const queue = [id]
    visited.add(id)
    for (let head = 0; head < queue.length; head++) {
      const u = queue[head]
      comp.push(u)
      for (const v of undirected.get(u)!) {
        if (!visited.has(v)) {
          visited.add(v)
          queue.push(v)
        }
      }
    }
    components.push(comp)
  }

  components.sort((a, b) => (b.length - a.length) || (order.get(a[0])! - order.get(b[0])!))

  const positions = new Map<string, { x: number; y: number }>()
  let offsetY = 0
  let maxCols = 0

  for (const comp of components) {
    const layers = layoutComponent(comp, order, undirected, oneWayOut, bothPeers)
    maxCols = Math.max(maxCols, layers.length)
    const compWidth = (layers.length - 1) * COL_STEP + NODE_WIDTH
    const maxRows = Math.max(...layers.map(layer => layer.length))
    const compHeight = (maxRows - 1) * ROW_STEP + NODE_HEIGHT

    layers.forEach((layer, col) => {
      const colHeight = (layer.length - 1) * ROW_STEP + NODE_HEIGHT
      const startY = offsetY + (compHeight - colHeight) / 2
      const x = col * COL_STEP - compWidth / 2
      layer.forEach((id, row) => {
        positions.set(id, { x, y: startY + row * ROW_STEP })
      })
    })
    offsetY += compHeight + COMPONENT_GAP
  }

  if (isolated.length) {
    const cols = components.length
      ? Math.min(isolated.length, Math.max(3, Math.min(4, maxCols)))
      : isolated.length <= 3
        ? isolated.length
        : isolated.length === 4
          ? 2
          : Math.min(4, Math.ceil(Math.sqrt(isolated.length * 1.5)))

    for (let i = 0; i < isolated.length; i += cols) {
      const rowItems = isolated.slice(i, i + cols)
      const rowWidth = (rowItems.length - 1) * COL_STEP + NODE_WIDTH
      rowItems.forEach((id, col) => {
        positions.set(id, { x: col * COL_STEP - rowWidth / 2, y: offsetY })
      })
      offsetY += ROW_STEP
    }
  }

  // Center entire layout around (0, 0).
  let minX = Infinity, maxX = -Infinity, minY = Infinity, maxY = -Infinity
  for (const pos of positions.values()) {
    minX = Math.min(minX, pos.x)
    maxX = Math.max(maxX, pos.x + NODE_WIDTH)
    minY = Math.min(minY, pos.y)
    maxY = Math.max(maxY, pos.y + NODE_HEIGHT)
  }
  const cx = (minX + maxX) / 2
  const cy = (minY + maxY) / 2
  for (const [id, pos] of positions) {
    positions.set(id, { x: Math.round(pos.x - cx), y: Math.round(pos.y - cy) })
  }
  return positions
}
const LAYOUT_KEY = 'wirehub.group-layout.v1'
export function readLayout(): Record<string, { x: number; y: number }> {
  try {
    const value: unknown = JSON.parse(localStorage.getItem(LAYOUT_KEY) ?? '{}')
    if (!value || typeof value !== 'object' || Array.isArray(value)) return {}
    return Object.fromEntries(Object.entries(value).filter(([, p]) => p && Number.isFinite(p.x) && Number.isFinite(p.y)))
  } catch { return {} }
}
export function saveLayout(nodes: GroupNode[]) {
  try { localStorage.setItem(LAYOUT_KEY, JSON.stringify(Object.fromEntries(nodes.map(n => [n.id, n.position])))) } catch { /* Layout remains usable when storage is unavailable. */ }
}
function nearestSide(node: GroupNode, toward: { x: number; y: number }) {
  const { x, y } = node.position
  let bestSide = Position.Top
  let bestDist = Infinity
  for (const [side, ax, ay] of [
    [Position.Top, x + NODE_WIDTH / 2, y],
    [Position.Right, x + NODE_WIDTH, y + NODE_HEIGHT / 2],
    [Position.Bottom, x + NODE_WIDTH / 2, y + NODE_HEIGHT],
    [Position.Left, x, y + NODE_HEIGHT / 2],
  ] as const) {
    const dist = (ax - toward.x) ** 2 + (ay - toward.y) ** 2
    if (dist < bestDist) { bestDist = dist; bestSide = side }
  }
  return bestSide
}
export function buildEdges(
  rules: Rule[],
  nodes: GroupNode[],
  selectedIds: readonly string[] = [],
  previous: readonly GroupEdge[] = [],
): GroupEdge[] {
  const keys = new Set(rules.map(ruleKey)), seen = new Set<string>()
  const nodeById = new Map(nodes.map(n => [n.id, n]))
  const selectedSet = new Set(selectedIds)
  const prevById = new Map(previous.map(edge => [edge.id, edge]))
  const next = rules.flatMap(({ from, to }) => {
    if (from === to) return [] // Self-access is a separate switch.
    const pair = JSON.stringify([from, to].sort())
    if (seen.has(pair)) return []
    seen.add(pair)
    const bidirectional = keys.has(ruleKey({ from: to, to: from }))
    const source = nodeById.get(from), target = nodeById.get(to)
    if (!source || !target) return []
    const sourceHandle = nearestSide(source, { x: target.position.x + NODE_WIDTH / 2, y: target.position.y + NODE_HEIGHT / 2 })
    const targetHandle = nearestSide(target, { x: source.position.x + NODE_WIDTH / 2, y: source.position.y + NODE_HEIGHT / 2 })
    const selected = selectedSet.has(pair)
    const ariaLabel = `${source.data.label} ${bidirectional ? '↔' : '→'} ${target.data.label}`
    const prev = prevById.get(pair)
    if (
      prev &&
      prev.source === from &&
      prev.target === to &&
      prev.sourceHandle === sourceHandle &&
      prev.targetHandle === targetHandle &&
      prev.data?.bidirectional === bidirectional &&
      Boolean(prev.selected) === selected &&
      prev.ariaLabel === ariaLabel
    ) {
      return [prev]
    }
    return [{
      id: pair, type: 'groupLink', source: from, target: to,
      sourceHandle, targetHandle, selected,
      data: bidirectional ? EDGE_DATA_BIDIRECTIONAL : EDGE_DATA_ONE_WAY,
      interactionWidth: 24, reconnectable: false, ariaLabel,
    } satisfies GroupEdge]
  })
  if (next.length === previous.length && next.every((edge, i) => edge === previous[i])) {
    return previous as GroupEdge[]
  }
  return next
}
