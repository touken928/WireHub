import { MarkerType, Position, type Connection, type Edge, type Node } from '@xyflow/react'
import type { components } from '../../api/schema'

type Group = components['schemas']['Group']
export type Rule = { from: string; to: string }
export type GroupNode = Node<{ label: string; members: number; internal: boolean }, 'peerGroup'>
export type GroupEdge = Edge<{ bidirectional: boolean }, 'groupLink'>
export const NODE_WIDTH = 184
export const NODE_HEIGHT = 80
export const SIDES = [Position.Top, Position.Right, Position.Bottom, Position.Left]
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
export function autoLayout(ids: string[]): Map<string, { x: number; y: number }> {
  const radius = Math.max(170, ids.length * 34)
  return new Map(ids.map((id, i) => {
    const angle = 2 * Math.PI * i / ids.length - (ids.length === 2 ? 0 : Math.PI / 2)
    return [id, ids.length === 1 ? { x: 0, y: 0 } : { x: radius * Math.cos(angle) - NODE_WIDTH / 2, y: radius * Math.sin(angle) - NODE_HEIGHT / 2 }]
  }))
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
export function buildEdges(rules: Rule[], nodes: GroupNode[]): GroupEdge[] {
  const keys = new Set(rules.map(ruleKey)), seen = new Set<string>()
  const nodeById = new Map(nodes.map(n => [n.id, n]))
  const arrow = { type: MarkerType.ArrowClosed, width: 16, height: 16, color: '#8090a4' }
  return rules.flatMap(({ from, to }) => {
    if (from === to) return [] // Self-access is a separate switch.
    const pair = JSON.stringify([from, to].sort())
    if (seen.has(pair)) return []
    seen.add(pair)
    const bidirectional = keys.has(ruleKey({ from: to, to: from }))
    const source = nodeById.get(from), target = nodeById.get(to)
    if (!source || !target) return []
    return [{
      id: pair, type: 'groupLink', source: from, target: to,
      sourceHandle: nearestSide(source, { x: target.position.x + NODE_WIDTH / 2, y: target.position.y + NODE_HEIGHT / 2 }),
      targetHandle: nearestSide(target, { x: source.position.x + NODE_WIDTH / 2, y: source.position.y + NODE_HEIGHT / 2 }),
      data: { bidirectional }, markerEnd: arrow, markerStart: bidirectional ? arrow : undefined,
      interactionWidth: 24, reconnectable: false, style: { stroke: '#8090a4', strokeWidth: 1.5 },
      ariaLabel: `${source.data.label} ${bidirectional ? '↔' : '→'} ${target.data.label}`,
    } satisfies GroupEdge]
  })
}
