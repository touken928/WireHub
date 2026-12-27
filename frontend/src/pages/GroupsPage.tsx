import { memo, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  Background, BaseEdge, ConnectionMode, Controls, Handle, Panel, ReactFlow, getBezierPath,
  useNodesInitialized, useNodesState, useReactFlow, useStore,
  type Connection, type EdgeProps, type NodeProps, type ReactFlowInstance,
} from '@xyflow/react'
import {
  ArrowDownLeft, ArrowLeftRight, ArrowRight, ArrowUpRight, Check, GitBranch,
  LayoutGrid, LoaderCircle, Plus, RotateCcw, Shield, Trash2, Users, X,
} from 'lucide-react'
import {
  EDGE_STROKE, EDGE_STROKE_SELECTED, SIDES, autoLayout, buildEdges, connectRules, connectionEnds,
  diffPolicyChanges, disconnectRules, readLayout, readRules, rebaseRules, sameRules, saveLayout,
  setLinkDirection, toggleSelfRule, type GroupEdge, type GroupNode, type Rule,
} from '../components/groups/graph'
import { isPeerOnline, sortPeersByIp, type Configuration, type Group, type Peer } from '../types'

type Props = {
  groups: Group[]
  peers: Peer[]
  policy: { saving: boolean; uncertain: boolean; error: string; conflict: Configuration | null }
  onResolveConflict: () => void
  onCreate: () => void
  onDelete: (group: Group) => void
  onSavePolicy: (changes: { id: string; allowed: string[] }[]) => Promise<void>
  onReload: () => Promise<void>
  onDirtyChange: (dirty: boolean) => void
}

type Selection = { kind: 'group'; id: string } | { kind: 'edges'; ids: string[] } | null

const EMPTY_IDS: string[] = []
const DASHED = { strokeDasharray: '6 4', animation: 'policy-flow .7s linear infinite' }
const EDGE_STYLES = [
  { stroke: EDGE_STROKE, strokeWidth: 1.5, ...DASHED },
  { stroke: EDGE_STROKE_SELECTED, strokeWidth: 2, ...DASHED },
  { stroke: EDGE_STROKE, strokeWidth: 1.5 },
  { stroke: EDGE_STROKE_SELECTED, strokeWidth: 2 },
]
const ARROW_ONE_WAY = 'M -5 -4.2 L 5.5 0 L -5 4.2 L -2.4 0 Z'
const ARROW_BOTH_WAYS = 'M 1.5 -3.6 L 9.5 0 L 1.5 3.6 L 3.4 0 Z M -1.5 -3.6 L -9.5 0 L -1.5 3.6 L -3.4 0 Z'
const BEZIER_CONTROLS = /C([-\d.e+]+),([-\d.e+]+) ([-\d.e+]+),([-\d.e+]+)/
const FIT_OPTIONS = { padding: 0.35, maxZoom: 1 }
const ARIA_LABELS = {
  'controls.zoomIn.ariaLabel': 'Zoom in',
  'controls.zoomOut.ariaLabel': 'Zoom out',
  'controls.fitView.ariaLabel': 'Fit view',
  'node.a11yDescription.default': 'Press Enter to select. Use arrow keys to move. Press Escape to cancel.',
  'edge.a11yDescription.default': 'Press Enter to select. Press Delete to disconnect.',
}

const GroupCard = memo(function GroupCard({ data, selected }: NodeProps<GroupNode>) {
  return (
    <div className={`flow-node${selected ? ' flow-node-selected' : ''}`}>
      {SIDES.map(side => (
        <Handle key={side} id={side} type="source" position={side} aria-label={`${data.label} ${side} handle`} />
      ))}
      <div className="flow-icon"><GitBranch size={16} /></div>
      <strong title={data.label}>{data.label}</strong>
      <span>{data.members} peers</span>
      {data.internal && <Shield className="flow-internal" size={12} aria-label="Intra-group access allowed" />}
    </div>
  )
})

const PolicyEdge = memo(function PolicyEdge({
  id, sourceX, sourceY, targetX, targetY, sourcePosition, targetPosition, data, selected,
}: EdgeProps<GroupEdge>) {
  const [path, labelX, labelY] = getBezierPath({ sourceX, sourceY, targetX, targetY, sourcePosition, targetPosition })
  const match = BEZIER_CONTROLS.exec(path)
  let tx = targetX - sourceX, ty = targetY - sourceY
  if (match) {
    const bx = Number(match[3]) + targetX - (sourceX + Number(match[1]))
    const by = Number(match[4]) + targetY - (sourceY + Number(match[2]))
    if (bx !== 0 || by !== 0) { tx = bx; ty = by }
  }
  const angle = (Math.atan2(ty, tx) * 180) / Math.PI
  const bidirectional = Boolean(data?.bidirectional)
  return (
    <>
      <BaseEdge id={id} path={path} interactionWidth={24} style={EDGE_STYLES[(bidirectional ? 2 : 0) + (selected ? 1 : 0)]} />
      <g transform={`translate(${labelX} ${labelY}) rotate(${angle})`}>
        <path
          d={bidirectional ? ARROW_BOTH_WAYS : ARROW_ONE_WAY}
          fill={selected ? EDGE_STROKE_SELECTED : EDGE_STROKE}
          stroke="#fbfcfe" strokeWidth={3.5} strokeLinejoin="round" paintOrder="stroke"
        />
      </g>
    </>
  )
})

const nodeTypes = { peerGroup: GroupCard }
const edgeTypes = { groupLink: PolicyEdge }

function FitCanvas({ groupIds }: { groupIds: string }) {
  const initialized = useNodesInitialized()
  const { fitView } = useReactFlow<GroupNode, GroupEdge>()
  const width = useStore(s => s.width)
  const height = useStore(s => s.height)
  const prev = useRef({ width: 0, height: 0, groupIds: '' })
  useEffect(() => {
    if (!initialized || !width || !height) return
    const unchanged =
      prev.current.width > 0 && prev.current.groupIds === groupIds &&
      Math.abs(width - prev.current.width) < 80 && Math.abs(height - prev.current.height) < 80
    prev.current = { width, height, groupIds }
    if (unchanged) return
    const frame = requestAnimationFrame(() => void fitView(FIT_OPTIONS))
    return () => cancelAnimationFrame(frame)
  }, [initialized, width, height, groupIds, fitView])
  return null
}

export default function GroupsPage({
  groups, peers, policy: { saving, uncertain, error, conflict },
  onResolveConflict, onCreate, onDelete, onSavePolicy, onReload, onDirtyChange,
}: Props) {
  const serverRules = useMemo(() => readRules(groups), [groups])
  const [draft, setDraft] = useState<Rule[] | null>(null)
  const draftBase = useRef<Rule[]>(serverRules)
  const rules = draft ?? serverRules
  const dirty = draft !== null && !sameRules(draft, serverRules)

  const [nodes, setNodes, onNodesChange] = useNodesState<GroupNode>([])
  const [both, setBoth] = useState(true)
  const [selection, setSelection] = useState<Selection>(null)

  const startNode = useRef<string | null>(null)
  const flow = useRef<ReactFlowInstance<GroupNode, GroupEdge> | null>(null)
  const positions = useRef(readLayout())
  const prevEdges = useRef<GroupEdge[]>([])

  const selectedGroupId = selection?.kind === 'group' ? selection.id : null
  const selectedEdgeIds = selection?.kind === 'edges' ? selection.ids : EMPTY_IDS
  const groupById = useMemo(() => new Map(groups.map(g => [g.id, g])), [groups])
  const selectedGroup = selectedGroupId ? groupById.get(selectedGroupId) : undefined

  const edges = useMemo(() => buildEdges(rules, nodes, selectedEdgeIds, prevEdges.current), [rules, nodes, selectedEdgeIds])
  useEffect(() => { prevEdges.current = edges }, [edges])

  const selectedEdge = selectedEdgeIds.length === 1 ? edges.find(e => e.id === selectedEdgeIds[0]) : undefined
  const locked = saving || uncertain || !!conflict

  useEffect(() => { onDirtyChange(dirty || uncertain || !!conflict) }, [dirty, uncertain, conflict, onDirtyChange])
  useEffect(() => () => onDirtyChange(false), [onDirtyChange])

  const peerCounts = new Map<string, number>()
  for (const peer of peers) peerCounts.set(peer.group_id, (peerCounts.get(peer.group_id) ?? 0) + 1)
  const selfSet = useMemo(() => new Set(rules.filter(r => r.from === r.to).map(r => r.from)), [rules])

  useEffect(() => {
    setNodes(current => {
      const byId = new Map(current.map(n => [n.id, n]))
      const same =
        current.length === groups.length &&
        groups.every((g, i) => {
          const n = current[i]
          return n.id === g.id && n.data.label === g.name && n.data.members === (peerCounts.get(g.id) ?? 0) &&
            n.data.internal === selfSet.has(g.id) && Boolean(n.selected) === (selectedGroupId === g.id)
        })
      if (same) return current

      let lazyLayout: Map<string, { x: number; y: number }> | null = null
      const fallbackPos = (id: string) => (lazyLayout ??= autoLayout(groups.map(g => g.id), rules)).get(id)!

      return groups.map(g => {
        const existing = byId.get(g.id)
        let position = existing?.position ?? positions.current[g.id] ?? fallbackPos(g.id)
        if (!existing && current.some(n => Math.abs(n.position.x - position.x) < 190 && Math.abs(n.position.y - position.y) < 90)) {
          position = { x: Math.max(...current.map(n => n.position.x)) + 240, y: position.y }
        }
        return {
          ...existing, id: g.id, type: 'peerGroup', position, deletable: false, selected: selectedGroupId === g.id,
          data: { label: g.name, members: peerCounts.get(g.id) ?? 0, internal: selfSet.has(g.id) },
        }
      })
    })
  }, [groups, peers, rules, selfSet, selectedGroupId, setNodes])

  const groupIds = groups.map(g => g.id).join(',')
  const edit = useCallback(
    (next: Rule[]) => {
      if (locked) return
      if (draft === null) draftBase.current = serverRules
      setDraft(next)
    },
    [locked, draft, serverRules],
  )

  const clearSelection = () => {
    setSelection(null)
    setNodes(cur => (cur.some(n => n.selected) ? cur.map(n => (n.selected ? { ...n, selected: false } : n)) : cur))
  }

  const onConnect = (connection: Connection) => {
    const { from, to } = connectionEnds(connection, startNode.current)
    startNode.current = null
    if (locked || !from || !to || from === to) return
    edit(connectRules(rules, from, to, both))
    if (selection?.kind === 'edges') setSelection(null)
  }

  const removeSelected = () => {
    if (locked || !selectedEdgeIds.length) return
    edit(disconnectRules(rules, edges.filter(edge => selectedEdgeIds.includes(edge.id))))
    setSelection(null)
  }

  const reload = async () => {
    try { await onReload(); setDraft(null); if (selection?.kind === 'edges') setSelection(null) }
    catch { /* Error kept by owner. */ }
  }

  const save = async () => {
    if (locked || !dirty) return
    try { await onSavePolicy(diffPolicyChanges(groups, serverRules, rules)); setDraft(null) }
    catch { /* Handled by owner. */ }
  }

  const arrange = () => {
    const layout = autoLayout(groups.map(g => g.id), rules)
    const next = nodes.map(n => ({ ...n, position: layout.get(n.id)! }))
    positions.current = Object.fromEntries(next.map(n => [n.id, n.position]))
    setNodes(next)
    saveLayout(next)
    requestAnimationFrame(() => void flow.current?.fitView(FIT_OPTIONS))
  }

  const nameOf = (id: string) => groupById.get(id)?.name ?? 'Removed group'
  const nowSec = Date.now() / 1000
  const members = selectedGroup ? sortPeersByIp(peers.filter(p => p.group_id === selectedGroup.id)) : []
  const onlineMembers = members.filter(p => isPeerOnline(p, nowSec)).length
  const selfAllowed = selectedGroup ? selfSet.has(selectedGroup.id) : false

  const outboundIds = new Set<string>(), inboundIds = new Set<string>(), ruleCounts = new Map<string, number>()
  for (const r of rules) {
    if (r.from === r.to) continue
    ruleCounts.set(r.from, (ruleCounts.get(r.from) ?? 0) + 1)
    ruleCounts.set(r.to, (ruleCounts.get(r.to) ?? 0) + 1)
    if (selectedGroup) {
      if (r.from === selectedGroup.id) outboundIds.add(r.to)
      if (r.to === selectedGroup.id) inboundIds.add(r.from)
    }
  }

  const connectedGroups = selectedGroup
    ? groups
        .filter(g => g.id !== selectedGroup.id && (outboundIds.has(g.id) || inboundIds.has(g.id)))
        .map(g => {
          const out = outboundIds.has(g.id), inc = inboundIds.has(g.id)
          return { group: g, mode: (out && inc ? 'both' : out ? 'out' : 'in') as 'both' | 'out' | 'in' }
        })
    : []

  const conflictRules = useMemo(() => (conflict ? readRules(conflict.groups) : []), [conflict])
  const conflictChangedIds = useMemo(
    () => (conflict ? new Set(diffPolicyChanges(conflict.groups, serverRules, conflictRules).map(c => c.id)) : new Set<string>()),
    [conflict, serverRules, conflictRules],
  )

  return (
    <div className="page-view policy-view">
      {error && (
        <div className="error-banner" role="alert">
          <span>{error}</span>
          {uncertain && <button type="button" onClick={() => void reload()} disabled={saving}>Reload policy</button>}
        </div>
      )}

      {conflict && (
        <section className="policy-conflict panel" aria-label="Policy conflict review">
          <div className="policy-conflict-head">
            <div>
              <h2>Review server changes</h2>
              <p>Your draft is retained. Server policy changed while you were editing.</p>
            </div>
            <div className="dialog-actions">
              <button type="button" className="button button-quiet" onClick={() => { setDraft(null); onResolveConflict() }}>
                Use server policy
              </button>
              <button
                type="button"
                className="button button-primary"
                onClick={() => {
                  const next = rebaseRules(draftBase.current, rules, conflict.groups)
                  draftBase.current = conflictRules
                  setDraft(next)
                  onResolveConflict()
                }}
              >
                Reapply my edits for review
              </button>
            </div>
          </div>
          <div className="conflict-changes">
            {conflict.groups.filter(g => conflictChangedIds.has(g.id)).map(group => (
              <p key={group.id}>
                <b>{group.name}</b>
                <span>
                  Server allows:{' '}
                  {(group.allowed_groups ?? []).map(id => conflict.groups.find(item => item.id === id)?.name ?? id).join(', ') || 'None'}
                </span>
              </p>
            ))}
            {groups.filter(g => !conflict.groups.some(cur => cur.id === g.id)).map(group => (
              <p key={group.id}><b>{group.name}</b><span>Deleted on server</span></p>
            ))}
          </div>
        </section>
      )}

      <div className="policy-workspace">
        <section className="panel graph-panel">
          <div className="graph-toolbar">
            <div className="graph-status">
              <span className={`status-dot${dirty || uncertain ? ' is-pending' : ' is-ready'}`} />
              <span>{uncertain ? 'Unconfirmed' : dirty ? 'Unsaved changes' : 'Policy canvas'}</span>
            </div>

            <div className="graph-actions">
              <div className="link-modes" role="group" aria-label="New link direction">
                <button type="button" aria-pressed={!both} disabled={locked} onClick={() => setBoth(false)} title="Drag from source to target">
                  <ArrowRight size={14} /> One way
                </button>
                <button type="button" aria-pressed={both} disabled={locked} onClick={() => setBoth(true)}>
                  <ArrowLeftRight size={14} /> Both ways
                </button>
              </div>
              <span className="toolbar-divider" aria-hidden="true" />
              <button type="button" className="icon-button" title="Auto layout" aria-label="Auto layout" disabled={locked || !groups.length} onClick={arrange}>
                <LayoutGrid size={15} />
              </button>
              {dirty && !uncertain && (
                <button
                  type="button"
                  className="icon-button"
                  title="Discard changes"
                  aria-label="Discard changes"
                  disabled={saving}
                  onClick={() => { setDraft(null); if (selection?.kind === 'edges') setSelection(null) }}
                >
                  <RotateCcw size={15} />
                </button>
              )}
              <button type="button" className="button button-primary compact" disabled={!dirty || locked} onClick={() => void save()}>
                {saving ? <LoaderCircle size={13} className="spin" /> : <Check size={13} />}
                {saving ? 'Saving' : 'Save'}
              </button>
            </div>
          </div>

          <div className="graph-canvas">
            <ReactFlow<GroupNode, GroupEdge>
              nodes={nodes}
              edges={edges}
              nodeTypes={nodeTypes}
              edgeTypes={edgeTypes}
              onInit={instance => { flow.current = instance }}
              onNodesChange={changes => {
                onNodesChange(changes)
                let selectedId: string | null = null
                for (const c of changes) if (c.type === 'select' && c.selected) selectedId = c.id
                if (selectedId) setSelection({ kind: 'group', id: selectedId })
                else if (changes.some(c => c.type === 'select' && !c.selected && c.id === selectedGroupId)) setSelection(null)
              }}
              onEdgesChange={changes => {
                const selectChanges = changes.filter(c => c.type === 'select')
                if (!selectChanges.length) return
                setSelection(cur => {
                  const ids = new Set(cur?.kind === 'edges' ? cur.ids : [])
                  for (const c of selectChanges) if (c.selected) ids.add(c.id); else ids.delete(c.id)
                  return ids.size ? { kind: 'edges', ids: [...ids] } : cur?.kind === 'edges' ? null : cur
                })
              }}
              onConnectStart={(_, params) => { startNode.current = params.nodeId }}
              onConnect={onConnect}
              onConnectEnd={() => { startNode.current = null }}
              onNodeDragStop={(_, node) => {
                positions.current[node.id] = node.position
                saveLayout(nodes.map(n => (n.id === node.id ? node : n)))
              }}
              connectionMode={ConnectionMode.Loose}
              nodesDraggable={!locked}
              nodesConnectable={!locked}
              edgesReconnectable={false}
              isValidConnection={connection => {
                const { from, to } = connectionEnds(connection, startNode.current)
                return !locked && from !== to && !sameRules(rules, connectRules(rules, from, to, both))
              }}
              onNodeClick={(_, node) => setSelection({ kind: 'group', id: node.id })}
              onPaneClick={clearSelection}
              onEdgeClick={(_, edge) => setSelection({ kind: 'edges', ids: [edge.id] })}
              onBeforeDelete={async ({ edges: toRemove }) => {
                if (!locked && toRemove.length) { edit(disconnectRules(rules, toRemove)); setSelection(null) }
                return false
              }}
              deleteKeyCode={['Backspace', 'Delete']}
              fitView
              fitViewOptions={FIT_OPTIONS}
              minZoom={0.15}
              maxZoom={1.5}
              aria-label="Group access graph"
              proOptions={{ hideAttribution: true }}
              ariaLabelConfig={ARIA_LABELS}
            >
              <FitCanvas groupIds={groupIds} />
              <Background color="#dde4ee" gap={22} size={1} />
              <Controls showInteractive={false} />
              <Panel position="top-left">
                <span className="canvas-badge"><Shield size={12} /> Default deny</span>
              </Panel>
            </ReactFlow>

            {!groups.length && (
              <div className="graph-empty">
                <GitBranch size={24} />
                <b>No groups yet</b>
                <button type="button" className="button button-primary" onClick={onCreate}><Plus size={15} /> New group</button>
              </div>
            )}
          </div>
        </section>

        <aside className="panel group-detail">
          {selectedGroup ? (
            <>
              <div className="detail-scroll">
                <div className="detail-hero">
                  <div className="detail-hero-head">
                    <div className="detail-hero-title">
                      <span className="eyebrow">GROUP</span>
                      <h2 title={selectedGroup.name}>{selectedGroup.name}</h2>
                    </div>
                    <button type="button" className="icon-button" aria-label="Close group details" onClick={clearSelection}><X size={16} /></button>
                  </div>
                  <div className="detail-metrics">
                    <div className="detail-metric">
                      <span>Peers</span>
                      <b className="mono">{members.length}{onlineMembers > 0 && <small> · {onlineMembers}</small>}</b>
                    </div>
                    <div className="detail-metric"><span>Outbound</span><b className="mono">{outboundIds.size}</b></div>
                    <div className="detail-metric"><span>Inbound</span><b className="mono">{inboundIds.size}</b></div>
                  </div>
                </div>

                <label className="intra-group-toggle">
                  <div className="intra-group-copy">
                    <span className="intra-group-label">Intra-group access</span>
                    <small>Allow members to reach each other</small>
                  </div>
                  <input
                    role="switch"
                    type="checkbox"
                    aria-label="Intra-group access"
                    checked={selfAllowed}
                    disabled={locked}
                    onChange={e => edit(toggleSelfRule(rules, selectedGroup.id, e.target.checked))}
                  />
                </label>

                <section className="detail-section">
                  <div className="detail-section-head">
                    <h3>Connections</h3>
                    <span className="badge mono">{connectedGroups.length}</span>
                  </div>
                  {connectedGroups.length ? (
                    <ul className="detail-links" aria-label="Group connections">
                      {connectedGroups.map(({ group: other, mode }) => (
                        <li className="detail-link-row" key={other.id}>
                          <span className={`detail-dir-badge is-${mode}`} title={mode === 'both' ? 'Bidirectional' : mode === 'out' ? 'Outbound' : 'Inbound'}>
                            {mode === 'both' ? <ArrowLeftRight size={12} /> : mode === 'out' ? <ArrowUpRight size={12} /> : <ArrowDownLeft size={12} />}
                          </span>
                          <span className="detail-link-name" title={other.name}>{other.name}</span>
                        </li>
                      ))}
                    </ul>
                  ) : (
                    <p className="detail-empty-hint">No group links yet. Drag handles on the canvas to connect.</p>
                  )}
                </section>

                <section className="detail-section group-members">
                  <div className="detail-section-head">
                    <h3><Users size={12} /> Members</h3>
                    <span className="badge mono">{members.length}</span>
                  </div>
                  {members.length ? (
                    <ul aria-label="Group members">
                      {members.map(peer => {
                        const enabled = peer.enabled !== false, recent = isPeerOnline(peer, nowSec)
                        return (
                          <li className={`detail-member${enabled ? '' : ' is-disabled'}`} key={peer.id}>
                            <span
                              className={`connection-dot${!enabled ? ' is-paused' : recent ? ' is-online' : ''}`}
                              title={!enabled ? 'Disabled' : recent ? 'Recent handshake' : 'No recent handshake'}
                            />
                            <span className="detail-member-name" title={peer.name}>{peer.name}</span>
                            <span className="detail-member-ip mono">{peer.ipv4}</span>
                          </li>
                        )
                      })}
                    </ul>
                  ) : (
                    <p className="detail-empty-hint">No peers assigned to this group.</p>
                  )}
                </section>
              </div>

              <div className="detail-footer">
                <button
                  type="button"
                  className="button button-quiet danger-on-hover detail-delete"
                  disabled={locked || dirty}
                  title={dirty ? 'Save or discard policy changes first' : undefined}
                  onClick={() => onDelete(selectedGroup)}
                >
                  <Trash2 size={14} /> Delete group
                </button>
              </div>
            </>
          ) : selectedEdge ? (
            <>
              <div className="detail-scroll">
                <div className="panel-head">
                  <div><span className="eyebrow">LINK</span><h2>Access direction</h2></div>
                  <button type="button" className="icon-button" aria-label="Close link details" onClick={clearSelection}><X size={16} /></button>
                </div>

                <div className="selected-link">
                  <b>{nameOf(selectedEdge.source)}</b>
                  {selectedEdge.data?.bidirectional ? <ArrowLeftRight size={18} /> : <ArrowRight size={18} />}
                  <b>{nameOf(selectedEdge.target)}</b>
                </div>

                <div className="edge-direction-options">
                  <button
                    type="button" className="button button-quiet" aria-pressed={!selectedEdge.data?.bidirectional}
                    disabled={locked} onClick={() => edit(setLinkDirection(rules, selectedEdge, 'forward'))}
                  >
                    <ArrowRight size={15} /> One way
                  </button>
                  <button
                    type="button" className="button button-quiet" aria-pressed={!!selectedEdge.data?.bidirectional}
                    disabled={locked} onClick={() => edit(setLinkDirection(rules, selectedEdge, 'both'))}
                  >
                    <ArrowLeftRight size={15} /> Both ways
                  </button>
                  <button
                    type="button" className="button button-quiet"
                    disabled={locked} onClick={() => edit(setLinkDirection(rules, selectedEdge, 'reverse'))}
                  >
                    <RotateCcw size={14} /> Reverse
                  </button>
                </div>
              </div>

              <div className="detail-footer">
                <button type="button" className="button button-quiet danger-on-hover detail-delete" disabled={locked} onClick={removeSelected}>
                  <X size={14} /> Disconnect
                </button>
              </div>
            </>
          ) : (
            <div className="detail-scroll">
              <div className="panel-head"><h2>Groups</h2><span className="badge mono">{groups.length}</span></div>
              {groups.length ? (
                <div className="detail-group-list">
                  {groups.map(g => {
                    const links = ruleCounts.get(g.id) ?? 0
                    return (
                      <button type="button" key={g.id} onClick={() => setSelection({ kind: 'group', id: g.id })}>
                        <span className="detail-list-icon"><GitBranch size={14} /></span>
                        <div className="detail-list-copy">
                          <b title={g.name}>{g.name}</b>
                          <small>{links ? `${links} rules` : 'Isolated'}</small>
                        </div>
                        <span className="mono">{peerCounts.get(g.id) ?? 0}</span>
                      </button>
                    )
                  })}
                </div>
              ) : (
                <p className="detail-empty-hint">Create a group to define access policies.</p>
              )}
            </div>
          )}
        </aside>
      </div>
    </div>
  )
}
