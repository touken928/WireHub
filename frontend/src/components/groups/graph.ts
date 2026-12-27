import { Position, type Connection, type Edge, type Node } from '@xyflow/react'
import type { Group } from '../../types'

export type Rule = { from: string; to: string }
export type GroupNode = Node<{ label: string; members: number; internal: boolean }, 'peerGroup'>
export type GroupEdge = Edge<{ bidirectional: boolean }, 'groupLink'>

const NODE_WIDTH = 184, NODE_HEIGHT = 80
const COL_STEP = NODE_WIDTH + 104, ROW_STEP = NODE_HEIGHT + 56, COMPONENT_GAP = 84
const LAYOUT_KEY = 'wirehub.group-layout.v1'

export const SIDES = [Position.Top, Position.Right, Position.Bottom, Position.Left]
export const EDGE_STROKE = '#8090a4'
export const EDGE_STROKE_SELECTED = '#2563eb'

const EDGE_DATA_BIDIRECTIONAL = { bidirectional: true }
const EDGE_DATA_ONE_WAY = { bidirectional: false }

const ruleKey = ({ from, to }: Rule) => `${from}\0${to}`
const pairKey = (a: string, b: string) => (a < b ? `${a}\0${b}` : `${b}\0${a}`)
const dedupeRules = (rules: Rule[]) => [...new Map(rules.map(rule => [ruleKey(rule), rule])).values()]

export function readRules(groups: Group[]): Rule[] {
  const ids = new Set(groups.map(g => g.id))
  return groups.flatMap(g => [...new Set(g.allowed_groups ?? [])].filter(to => ids.has(to)).map(to => ({ from: g.id, to })))
}

export function sameRules(a: Rule[], b: Rule[]): boolean {
  const keys = new Set(a.map(ruleKey)), other = new Set(b.map(ruleKey))
  return keys.size === other.size && [...other].every(key => keys.has(key))
}

export function rebaseRules(base: Rule[], draft: Rule[], serverGroups: Group[]): Rule[] {
  const original = new Set(base.map(ruleKey)), desired = new Set(draft.map(ruleKey))
  const removed = new Set([...original].filter(key => !desired.has(key)))
  const ids = new Set(serverGroups.map(group => group.id))
  const additions = draft.filter(rule => !original.has(ruleKey(rule)))
  return dedupeRules(
    [...readRules(serverGroups).filter(rule => !removed.has(ruleKey(rule))), ...additions].filter(
      r => ids.has(r.from) && ids.has(r.to),
    ),
  )
}

// Loose connections may report source/target by handle type. Policy follows the gesture.
export function connectionEnds(connection: Pick<Connection, 'source' | 'target'>, start: string | null) {
  const from = start ?? connection.source
  return { from, to: from === connection.source ? connection.target : connection.source }
}

export function connectRules(rules: Rule[], from: string, to: string, both: boolean): Rule[] {
  if (from === to) return rules
  return dedupeRules(both ? [...rules, { from, to }, { from: to, to: from }] : [...rules, { from, to }])
}

export function disconnectRules(rules: Rule[], edges: GroupEdge[]): Rule[] {
  return rules.filter(
    r => !edges.some(e => (r.from === e.source && r.to === e.target) || (e.data?.bidirectional && r.from === e.target && r.to === e.source)),
  )
}

export function setLinkDirection(rules: Rule[], edge: GroupEdge, mode: 'forward' | 'both' | 'reverse'): Rule[] {
  const rest = rules.filter(r => !((r.from === edge.source && r.to === edge.target) || (r.from === edge.target && r.to === edge.source)))
  return mode === 'reverse'
    ? connectRules(rest, edge.target, edge.source, false)
    : connectRules(rest, edge.source, edge.target, mode === 'both')
}

export function toggleSelfRule(rules: Rule[], id: string, allowed: boolean): Rule[] {
  const without = rules.filter(r => !(r.from === id && r.to === id))
  return allowed ? [...without, { from: id, to: id }] : without
}

export function diffPolicyChanges(groups: Group[], beforeRules: Rule[], afterRules: Rule[]) {
  const groupBy = (items: Rule[]) => {
    const map = new Map<string, Set<string>>()
    for (const { from, to } of items) {
      let set = map.get(from)
      if (!set) { set = new Set(); map.set(from, set) }
      set.add(to)
    }
    return map
  }
  const before = groupBy(beforeRules), after = groupBy(afterRules)
  const changes: { id: string; allowed: string[] }[] = []
  for (const g of groups) {
    const prev = before.get(g.id), next = after.get(g.id)
    const prevSize = prev?.size ?? 0, nextSize = next?.size ?? 0
    if (prevSize !== nextSize || (next && [...next].some(id => !prev?.has(id)))) {
      changes.push({ id: g.id, allowed: next ? [...next] : [] })
    }
  }
  return changes
}

function layoutComponent(
  comp: string[],
  order: Map<string, number>,
  undirected: Map<string, Set<string>>,
  oneWayOut: Map<string, Set<string>>,
  bothPeers: Map<string, Set<string>>,
): string[][] {
  const byOrder = (a: string, b: string) => order.get(a)! - order.get(b)!
  const sorted = [...comp].sort(byOrder)
  const rank = new Map<string, number>()

  if (sorted.some(id => oneWayOut.get(id)!.size > 0)) {
    const inDeg = new Map(sorted.map(id => [id, 0]))
    for (const u of sorted) for (const v of oneWayOut.get(u)!) inDeg.set(v, inDeg.get(v)! + 1)
    const state = new Map<string, 1 | 2>()
    const dagOut = new Map<string, string[]>(sorted.map(id => [id, []]))
    const dagIn = new Map(sorted.map(id => [id, 0]))

    const visit = (u: string) => {
      state.set(u, 1)
      for (const v of [...oneWayOut.get(u)!].sort(byOrder)) {
        if (state.get(v) === 1) continue
        dagOut.get(u)!.push(v)
        dagIn.set(v, dagIn.get(v)! + 1)
        if (!state.has(v)) visit(v)
      }
      state.set(u, 2)
    }
    for (const id of [...sorted].sort((a, b) => inDeg.get(a)! - inDeg.get(b)! || byOrder(a, b))) {
      if (!state.has(id)) visit(id)
    }

    const queue = sorted.filter(id => dagIn.get(id) === 0)
    const remIn = new Map(dagIn)
    for (const id of sorted) rank.set(id, 0)
    for (let i = 0; i < queue.length; i++) {
      const u = queue[i], next = rank.get(u)! + 1
      for (const v of dagOut.get(u)!) {
        if (next > rank.get(v)!) rank.set(v, next)
        const deg = remIn.get(v)! - 1
        remIn.set(v, deg)
        if (deg === 0) queue.push(v)
      }
    }
    for (const u of sorted) {
      const outs = dagOut.get(u)!
      if (dagIn.get(u) === 0 && outs.length > 0 && bothPeers.get(u)!.size === 0) {
        rank.set(u, Math.min(...outs.map(v => rank.get(v)!)) - 1)
      }
    }
    for (let pass = 0; pass < 2; pass++) {
      for (const u of sorted) {
        if (dagIn.get(u) === 0 && dagOut.get(u)!.length === 0) {
          const peers = [...bothPeers.get(u)!]
          if (peers.length) rank.set(u, Math.round(peers.reduce((s, p) => s + rank.get(p)!, 0) / peers.length))
        }
      }
    }
  } else if (sorted.length === 2) {
    rank.set(sorted[0], 0); rank.set(sorted[1], 1)
  } else {
    const hub = [...sorted].sort((a, b) => undirected.get(b)!.size - undirected.get(a)!.size || byOrder(a, b))[0]
    const dist = new Map<string, number>([[hub, 0]])
    const bfs = [hub]
    for (let i = 0; i < bfs.length; i++) {
      const u = bfs[i]
      for (const v of [...undirected.get(u)!].sort(byOrder)) {
        if (!dist.has(v)) { dist.set(v, dist.get(u)! + 1); bfs.push(v) }
      }
    }
    const leaves = sorted.filter(id => id !== hub)
    if (Math.max(...dist.values()) === 1 && leaves.length >= 3) {
      if (leaves.every(id => undirected.get(id)!.size === 1)) {
        const split = Math.ceil(leaves.length / 2)
        rank.set(hub, 1)
        leaves.forEach((id, i) => rank.set(id, i < split ? 0 : 2))
      } else {
        const cols = Math.max(2, Math.ceil(Math.sqrt(sorted.length)))
        sorted.forEach((id, i) => rank.set(id, i % cols))
      }
    } else {
      for (const [id, d] of dist) rank.set(id, d)
    }
  }

  const layers = [...new Set(rank.values())].sort((a, b) => a - b).map(r => sorted.filter(id => rank.get(id) === r))
  const sortLayerBy = (layer: string[], adjacent: string[]) => {
    const pos = new Map(adjacent.map((id, i) => [id, i]))
    const idx = new Map(layer.map((id, i) => [id, i]))
    const score = (id: string) => {
      let sum = 0, count = 0
      for (const n of undirected.get(id)!) { const p = pos.get(n); if (p !== undefined) { sum += p; ++count } }
      return count ? sum / count : idx.get(id)!
    }
    layer.sort((a, b) => score(a) - score(b) || idx.get(a)! - idx.get(b)!)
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

  const valid = rules.filter(r => r.from !== r.to && idSet.has(r.from) && idSet.has(r.to))
  const ruleKeys = new Set(valid.map(ruleKey))
  for (const { from, to } of valid) {
    undirected.get(from)!.add(to); undirected.get(to)!.add(from)
    if (ruleKeys.has(ruleKey({ from: to, to: from }))) { bothPeers.get(from)!.add(to); bothPeers.get(to)!.add(from) }
    else oneWayOut.get(from)!.add(to)
  }

  const isolated: string[] = [], visited = new Set<string>(), components: string[][] = []
  for (const id of uniqueIds) {
    if (visited.has(id)) continue
    visited.add(id)
    if (undirected.get(id)!.size === 0) { isolated.push(id); continue }
    const comp = [id]
    for (let i = 0; i < comp.length; i++) {
      for (const v of undirected.get(comp[i])!) if (!visited.has(v)) { visited.add(v); comp.push(v) }
    }
    components.push(comp)
  }
  components.sort((a, b) => b.length - a.length || order.get(a[0])! - order.get(b[0])!)

  const positions = new Map<string, { x: number; y: number }>()
  let offsetY = 0, maxCols = 0
  for (const comp of components) {
    const layers = layoutComponent(comp, order, undirected, oneWayOut, bothPeers)
    maxCols = Math.max(maxCols, layers.length)
    const compW = (layers.length - 1) * COL_STEP + NODE_WIDTH
    const compH = (Math.max(...layers.map(l => l.length)) - 1) * ROW_STEP + NODE_HEIGHT
    layers.forEach((layer, col) => {
      const startY = offsetY + (compH - ((layer.length - 1) * ROW_STEP + NODE_HEIGHT)) / 2
      const x = col * COL_STEP - compW / 2
      layer.forEach((id, row) => positions.set(id, { x, y: startY + row * ROW_STEP }))
    })
    offsetY += compH + COMPONENT_GAP
  }

  if (isolated.length) {
    const cols = components.length ? Math.min(isolated.length, Math.max(3, Math.min(4, maxCols)))
      : isolated.length <= 3 ? isolated.length
        : isolated.length === 4 ? 2 : Math.min(4, Math.ceil(Math.sqrt(isolated.length * 1.5)))
    for (let i = 0; i < isolated.length; i += cols) {
      const row = isolated.slice(i, i + cols)
      const rowW = (row.length - 1) * COL_STEP + NODE_WIDTH
      row.forEach((id, col) => positions.set(id, { x: col * COL_STEP - rowW / 2, y: offsetY }))
      offsetY += ROW_STEP
    }
  }

  let minX = Infinity, maxX = -Infinity, minY = Infinity, maxY = -Infinity
  for (const pos of positions.values()) {
    minX = Math.min(minX, pos.x); maxX = Math.max(maxX, pos.x + NODE_WIDTH)
    minY = Math.min(minY, pos.y); maxY = Math.max(maxY, pos.y + NODE_HEIGHT)
  }
  const cx = (minX + maxX) / 2, cy = (minY + maxY) / 2
  for (const [id, pos] of positions) positions.set(id, { x: Math.round(pos.x - cx), y: Math.round(pos.y - cy) })
  return positions
}

export function readLayout(): Record<string, { x: number; y: number }> {
  try {
    const value: unknown = JSON.parse(localStorage.getItem(LAYOUT_KEY) ?? '{}')
    if (!value || typeof value !== 'object' || Array.isArray(value)) return {}
    return Object.fromEntries(Object.entries(value).filter(([, p]) => p && Number.isFinite(p.x) && Number.isFinite(p.y)))
  } catch { return {} }
}

export function saveLayout(nodes: GroupNode[]) {
  try { localStorage.setItem(LAYOUT_KEY, JSON.stringify(Object.fromEntries(nodes.map(n => [n.id, n.position])))) }
  catch { /* Layout remains usable when storage is unavailable. */ }
}

function nearestSide(node: GroupNode, toward: { x: number; y: number }): Position {
  const dx = toward.x - (node.position.x + NODE_WIDTH / 2)
  const dy = toward.y - (node.position.y + NODE_HEIGHT / 2)
  const hDist = (Math.abs(dx) - NODE_WIDTH / 2) ** 2 + dy * dy
  const vDist = dx * dx + (Math.abs(dy) - NODE_HEIGHT / 2) ** 2
  return hDist <= vDist ? (dx >= 0 ? Position.Right : Position.Left) : dy >= 0 ? Position.Bottom : Position.Top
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
  const prevById = new Map(previous.map(e => [e.id, e]))
  const next: GroupEdge[] = []

  for (const { from, to } of rules) {
    if (from === to) continue
    const pair = pairKey(from, to)
    if (seen.has(pair)) continue
    seen.add(pair)
    const source = nodeById.get(from), target = nodeById.get(to)
    if (!source || !target) continue
    const bidirectional = keys.has(ruleKey({ from: to, to: from }))
    const sourceHandle = nearestSide(source, { x: target.position.x + NODE_WIDTH / 2, y: target.position.y + NODE_HEIGHT / 2 })
    const targetHandle = nearestSide(target, { x: source.position.x + NODE_WIDTH / 2, y: source.position.y + NODE_HEIGHT / 2 })
    const selected = selectedSet.has(pair)
    const ariaLabel = `${source.data.label} ${bidirectional ? '↔' : '→'} ${target.data.label}`
    const prev = prevById.get(pair)
    if (
      prev && prev.source === from && prev.target === to &&
      prev.sourceHandle === sourceHandle && prev.targetHandle === targetHandle &&
      prev.data?.bidirectional === bidirectional && Boolean(prev.selected) === selected && prev.ariaLabel === ariaLabel
    ) {
      next.push(prev)
    } else {
      next.push({
        id: pair, type: 'groupLink', source: from, target: to, sourceHandle, targetHandle, selected,
        data: bidirectional ? EDGE_DATA_BIDIRECTIONAL : EDGE_DATA_ONE_WAY,
        interactionWidth: 24, reconnectable: false, ariaLabel,
      })
    }
  }
  return next.length === previous.length && next.every((e, i) => e === previous[i]) ? (previous as GroupEdge[]) : next
}
