import { memo, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  Background,
  BaseEdge,
  ConnectionMode,
  Controls,
  Handle,
  Panel,
  ReactFlow,
  getBezierPath,
  useNodesInitialized,
  useNodesState,
  useReactFlow,
  useStore,
  type Connection,
  type EdgeProps,
  type NodeProps,
  type ReactFlowInstance,
} from '@xyflow/react'
import {
  ArrowDownLeft,
  ArrowLeftRight,
  ArrowRight,
  ArrowUpRight,
  Check,
  GitBranch,
  LayoutGrid,
  LoaderCircle,
  Plus,
  RotateCcw,
  Shield,
  Trash2,
  Users,
  X,
} from 'lucide-react'
import {
  EDGE_STROKE,
  EDGE_STROKE_SELECTED,
  SIDES,
  autoLayout,
  buildEdges,
  connectRules,
  connectionEnds,
  disconnectRules,
  readLayout,
  readRules,
  rebaseRules,
  sameRules,
  saveLayout,
  setLinkDirection,
  type GroupEdge,
  type GroupNode,
  type Rule,
} from '../components/groups/graph'
import { isPeerOnline, type Group, type Peer } from '../types'

type Props = {
  conflict: { revision: number; groups: Group[] } | null
  onResolveConflict: () => void
  groups: Group[]
  peers: Peer[]
  onCreate: () => void
  saving: boolean
  uncertain: boolean
  error: string
  onDelete: (group: Group) => void
  onSavePolicy: (changes: { id: string; allowed: string[] }[]) => Promise<void>
  onReload: () => Promise<void>
  onDirtyChange: (dirty: boolean) => void
}

const GroupCard = memo(function GroupCard({ data, selected }: NodeProps<GroupNode>) {
  return (
    <div className={`flow-node${selected ? ' flow-node-selected' : ''}`}>
      {SIDES.map(side => (
        <Handle key={side} id={side} type="source" position={side} aria-label={`${data.label} ${side} handle`} />
      ))}
      <div className="flow-icon">
        <GitBranch size={16} />
      </div>
      <strong title={data.label}>{data.label}</strong>
      <span>{data.members} peers</span>
      {data.internal && <Shield className="flow-internal" size={12} aria-label="Intra-group access allowed" />}
    </div>
  )
})

const EDGE_STYLE_SOLID = { stroke: EDGE_STROKE, strokeWidth: 1.5 }
const EDGE_STYLE_SOLID_SELECTED = { stroke: EDGE_STROKE_SELECTED, strokeWidth: 2 }
const EDGE_STYLE_DASHED = {
  stroke: EDGE_STROKE,
  strokeWidth: 1.5,
  strokeDasharray: '6 4',
  animation: 'policy-flow .7s linear infinite',
}
const EDGE_STYLE_DASHED_SELECTED = {
  stroke: EDGE_STROKE_SELECTED,
  strokeWidth: 2,
  strokeDasharray: '6 4',
  animation: 'policy-flow .7s linear infinite',
}

const ARROW_ONE_WAY = 'M -5 -4.2 L 5.5 0 L -5 4.2 L -2.4 0 Z'
const ARROW_BOTH_WAYS = 'M 1.5 -3.6 L 9.5 0 L 1.5 3.6 L 3.4 0 Z M -1.5 -3.6 L -9.5 0 L -1.5 3.6 L -3.4 0 Z'
const BEZIER_CONTROLS = /C([-\d.e+]+),([-\d.e+]+) ([-\d.e+]+),([-\d.e+]+)/

function bezierMidpointAngle(path: string, sourceX: number, sourceY: number, targetX: number, targetY: number) {
  const match = BEZIER_CONTROLS.exec(path)
  let tx = targetX - sourceX
  let ty = targetY - sourceY
  if (match) {
    const c1x = Number(match[1])
    const c1y = Number(match[2])
    const c2x = Number(match[3])
    const c2y = Number(match[4])
    const bx = c2x + targetX - (sourceX + c1x)
    const by = c2y + targetY - (sourceY + c1y)
    if (bx !== 0 || by !== 0) {
      tx = bx
      ty = by
    }
  }
  return (Math.atan2(ty, tx) * 180) / Math.PI
}

const PolicyEdge = memo(function PolicyEdge({
  id,
  sourceX,
  sourceY,
  targetX,
  targetY,
  sourcePosition,
  targetPosition,
  data,
  selected,
}: EdgeProps<GroupEdge>) {
  const [path, labelX, labelY] = getBezierPath({
    sourceX,
    sourceY,
    targetX,
    targetY,
    sourcePosition,
    targetPosition,
  })
  const angle = bezierMidpointAngle(path, sourceX, sourceY, targetX, targetY)
  const bidirectional = Boolean(data?.bidirectional)
  const color = selected ? EDGE_STROKE_SELECTED : EDGE_STROKE
  const edgeStyle = bidirectional
    ? selected
      ? EDGE_STYLE_SOLID_SELECTED
      : EDGE_STYLE_SOLID
    : selected
      ? EDGE_STYLE_DASHED_SELECTED
      : EDGE_STYLE_DASHED
  return (
    <>
      <BaseEdge
        id={id}
        path={path}
        interactionWidth={24}
        style={edgeStyle}
      />
      <g transform={`translate(${labelX} ${labelY}) rotate(${angle})`}>
        <path
          d={bidirectional ? ARROW_BOTH_WAYS : ARROW_ONE_WAY}
          fill={color}
          stroke="#fbfcfe"
          strokeWidth={3.5}
          strokeLinejoin="round"
          paintOrder="stroke"
        />
      </g>
    </>
  )
})

const nodeTypes = { peerGroup: GroupCard }
const edgeTypes = { groupLink: PolicyEdge }
const fitOptions = { padding: 0.35, maxZoom: 1 }

function FitCanvas({ groupIds }: { groupIds: string }) {
  const initialized = useNodesInitialized()
  const { fitView } = useReactFlow<GroupNode, GroupEdge>()
  const width = useStore(state => state.width)
  const height = useStore(state => state.height)
  const prev = useRef({ width: 0, height: 0, groupIds: '' })
  useEffect(() => {
    if (!initialized || !width || !height) return
    const sameGroups = prev.current.groupIds === groupIds
    const dw = Math.abs(width - prev.current.width)
    const dh = Math.abs(height - prev.current.height)
    const first = prev.current.width === 0
    prev.current = { width, height, groupIds }
    if (!first && sameGroups && dw < 80 && dh < 80) return
    const frame = requestAnimationFrame(() => {
      void fitView(fitOptions)
    })
    return () => cancelAnimationFrame(frame)
  }, [initialized, width, height, groupIds, fitView])
  return null
}

export default function GroupsPage({
  groups,
  peers,
  onCreate,
  saving,
  uncertain,
  error,
  conflict,
  onResolveConflict,
  onDelete,
  onSavePolicy,
  onReload,
  onDirtyChange,
}: Props) {
  const serverRules = useMemo(() => readRules(groups), [groups])
  const [draft, setDraft] = useState<Rule[] | null>(null)
  const draftBase = useRef<Rule[]>(serverRules)
  const rules = draft ?? serverRules
  const dirty = draft !== null && !sameRules(draft, serverRules)

  const [nodes, setNodes, onNodesChange] = useNodesState<GroupNode>([])
  const [both, setBoth] = useState(true)
  const [selectedGroupId, setSelectedGroupId] = useState<string | null>(null)
  const [selectedEdges, setSelectedEdges] = useState<string[]>([])

  const startNode = useRef<string | null>(null)
  const flow = useRef<ReactFlowInstance<GroupNode, GroupEdge> | null>(null)
  const positions = useRef(readLayout())
  const prevEdges = useRef<GroupEdge[]>([])

  const selectedGroup = groups.find(g => g.id === selectedGroupId)
  const edges = useMemo(
    () => buildEdges(rules, nodes, selectedEdges, prevEdges.current),
    [rules, nodes, selectedEdges],
  )
  useEffect(() => {
    prevEdges.current = edges
  }, [edges])
  const selectedEdge = selectedEdges.length === 1 ? edges.find(e => e.id === selectedEdges[0]) : undefined
  const locked = saving || uncertain || !!conflict

  useEffect(() => {
    onDirtyChange(dirty || uncertain || !!conflict)
  }, [dirty, uncertain, conflict, onDirtyChange])
  useEffect(() => () => onDirtyChange(false), [onDirtyChange])

  useEffect(() => {
    const layout = autoLayout(groups.map(g => g.id), rules)
    setNodes(current =>
      groups.map(g => {
        const existing = current.find(node => node.id === g.id)
        let position = existing?.position ?? positions.current[g.id] ?? layout.get(g.id)!
        if (
          !existing &&
          current.some(n => Math.abs(n.position.x - position.x) < 190 && Math.abs(n.position.y - position.y) < 90)
        ) {
          position = { x: Math.max(...current.map(n => n.position.x)) + 240, y: position.y }
        }
        return {
          ...existing,
          id: g.id,
          type: 'peerGroup',
          position,
          deletable: false,
          selected: selectedGroupId === g.id,
          data: {
            label: g.name,
            members: peers.filter(p => p.group_id === g.id).length,
            internal: rules.some(r => r.from === g.id && r.to === g.id),
          },
        }
      }),
    )
  }, [groups, peers, rules, selectedGroupId, setNodes])

  const groupIds = groups.map(g => g.id).join(',')
  const edit = useCallback(
    (next: Rule[]) => {
      if (!locked) {
        if (draft === null) draftBase.current = serverRules
        setDraft(next)
      }
    },
    [locked, draft, serverRules],
  )

  const onConnect = (connection: Connection) => {
    const { from, to } = connectionEnds(connection, startNode.current)
    startNode.current = null
    if (locked || !from || !to || from === to) return
    edit(connectRules(rules, from, to, both))
    setSelectedEdges([])
  }

  const removeSelected = () => {
    if (locked) return
    edit(disconnectRules(rules, edges.filter(edge => selectedEdges.includes(edge.id))))
    setSelectedEdges([])
  }

  const reload = async () => {
    try {
      await onReload()
      setDraft(null)
      setSelectedEdges([])
    } catch {
      /* Error kept by owner. */
    }
  }

  const save = async () => {
    if (locked || !dirty) return
    const changed = groups.filter(
      g => !sameRules(serverRules.filter(r => r.from === g.id), rules.filter(r => r.from === g.id)),
    )
    try {
      await onSavePolicy(changed.map(g => ({ id: g.id, allowed: rules.filter(r => r.from === g.id).map(r => r.to) })))
      setDraft(null)
    } catch {
      /* Handled by owner. */
    }
  }

  const arrange = () => {
    const layout = autoLayout(groups.map(g => g.id), rules)
    const next = nodes.map(n => ({ ...n, position: layout.get(n.id)! }))
    setNodes(next)
    saveLayout(next)
    requestAnimationFrame(() => {
      void flow.current?.fitView(fitOptions)
    })
  }

  const selectGroup = (id: string) => {
    setSelectedGroupId(id)
    setSelectedEdges([])
  }

  const clearSelection = () => {
    setSelectedGroupId(null)
    setSelectedEdges([])
    setNodes(current => current.map(node => ({ ...node, selected: false })))
  }

  const nameOf = (id: string) => groups.find(g => g.id === id)?.name ?? 'Removed group'
  const members = selectedGroup
    ? [...peers.filter(p => p.group_id === selectedGroup.id)].sort((a, b) =>
        a.ipv4.localeCompare(b.ipv4, 'en', { numeric: true }),
      )
    : []
  const nowSec = Date.now() / 1000
  const onlineMembers = members.filter(p => isPeerOnline(p, nowSec)).length
  const selfAllowed = selectedGroup ? rules.some(r => r.from === selectedGroup.id && r.to === selectedGroup.id) : false
  const outboundIds = selectedGroup
    ? new Set(rules.filter(r => r.from === selectedGroup.id && r.to !== selectedGroup.id).map(r => r.to))
    : new Set<string>()
  const inboundIds = selectedGroup
    ? new Set(rules.filter(r => r.to === selectedGroup.id && r.from !== selectedGroup.id).map(r => r.from))
    : new Set<string>()

  const connectedGroups = selectedGroup
    ? groups
        .filter(g => g.id !== selectedGroup.id && (outboundIds.has(g.id) || inboundIds.has(g.id)))
        .map(g => {
          const out = outboundIds.has(g.id)
          const inc = inboundIds.has(g.id)
          const mode: 'both' | 'out' | 'in' = out && inc ? 'both' : out ? 'out' : 'in'
          return { group: g, mode }
        })
    : []

  return (
    <div className="page-view policy-view">
      {error && (
        <div className="error-banner" role="alert">
          <span>{error}</span>
          {uncertain && (
            <button type="button" onClick={() => void reload()} disabled={saving}>
              Reload policy
            </button>
          )}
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
              <button
                type="button"
                className="button button-quiet"
                onClick={() => {
                  setDraft(null)
                  onResolveConflict()
                }}
              >
                Use server policy
              </button>
              <button
                type="button"
                className="button button-primary"
                onClick={() => {
                  const next = rebaseRules(draftBase.current, rules, conflict.groups)
                  draftBase.current = readRules(conflict.groups)
                  setDraft(next)
                  onResolveConflict()
                }}
              >
                Reapply my edits for review
              </button>
            </div>
          </div>
          <div className="conflict-changes">
            {conflict.groups
              .filter(
                group =>
                  !sameRules(
                    serverRules.filter(rule => rule.from === group.id),
                    readRules(conflict.groups).filter(rule => rule.from === group.id),
                  ),
              )
              .map(group => (
                <p key={group.id}>
                  <b>{group.name}</b>
                  <span>
                    Server allows:{' '}
                    {(group.allowed_groups ?? [])
                      .map(id => conflict.groups.find(item => item.id === id)?.name ?? id)
                      .join(', ') || 'None'}
                  </span>
                </p>
              ))}
            {groups
              .filter(group => !conflict.groups.some(current => current.id === group.id))
              .map(group => (
                <p key={group.id}>
                  <b>{group.name}</b>
                  <span>Deleted on server</span>
                </p>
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
                <button
                  type="button"
                  aria-pressed={!both}
                  disabled={locked}
                  onClick={() => setBoth(false)}
                  title="Drag from source to target"
                >
                  <ArrowRight size={14} />
                  One way
                </button>
                <button type="button" aria-pressed={both} disabled={locked} onClick={() => setBoth(true)}>
                  <ArrowLeftRight size={14} />
                  Both ways
                </button>
              </div>

              <span className="toolbar-divider" aria-hidden="true" />

              <button
                type="button"
                className="icon-button"
                title="Auto layout"
                aria-label="Auto layout"
                disabled={locked || !groups.length}
                onClick={arrange}
              >
                <LayoutGrid size={15} />
              </button>

              {dirty && !uncertain && (
                <button
                  type="button"
                  className="icon-button"
                  title="Discard changes"
                  aria-label="Discard changes"
                  disabled={saving}
                  onClick={() => {
                    setDraft(null)
                    setSelectedEdges([])
                  }}
                >
                  <RotateCcw size={15} />
                </button>
              )}

              <button
                type="button"
                className="button button-primary compact"
                disabled={!dirty || locked}
                onClick={() => void save()}
              >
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
              onInit={instance => {
                flow.current = instance
              }}
              onNodesChange={changes => {
                onNodesChange(changes)
                let selectedId: string | null = null
                for (const change of changes) {
                  if (change.type === 'select' && change.selected) selectedId = change.id
                }
                if (selectedId) {
                  setSelectedGroupId(selectedId)
                  setSelectedEdges([])
                } else if (
                  changes.some(change => change.type === 'select' && !change.selected && change.id === selectedGroupId)
                ) {
                  setSelectedGroupId(null)
                }
              }}
              onEdgesChange={changes => {
                if (changes.some(change => change.type === 'select' && change.selected)) setSelectedGroupId(null)
                setSelectedEdges(current => {
                  const ids = new Set(current)
                  for (const change of changes) {
                    if (change.type === 'select') {
                      if (change.selected) ids.add(change.id)
                      else ids.delete(change.id)
                    }
                  }
                  return [...ids]
                })
              }}
              onConnectStart={(_, params) => {
                startNode.current = params.nodeId
              }}
              onConnect={onConnect}
              onConnectEnd={() => {
                startNode.current = null
              }}
              onNodeDragStop={(_, node) => saveLayout(nodes.map(n => (n.id === node.id ? node : n)))}
              connectionMode={ConnectionMode.Loose}
              nodesDraggable={!locked}
              nodesConnectable={!locked}
              edgesReconnectable={false}
              isValidConnection={connection => {
                const { from, to } = connectionEnds(connection, startNode.current)
                return !locked && from !== to && !sameRules(rules, connectRules(rules, from, to, both))
              }}
              onNodeClick={(_, node) => selectGroup(node.id)}
              onPaneClick={clearSelection}
              onEdgeClick={(_, edge) => {
                setSelectedEdges([edge.id])
                setSelectedGroupId(null)
              }}
              onBeforeDelete={async ({ edges: toRemove }) => {
                if (!locked && toRemove.length) {
                  edit(disconnectRules(rules, toRemove))
                  setSelectedEdges([])
                }
                return false
              }}
              deleteKeyCode={['Backspace', 'Delete']}
              fitView
              fitViewOptions={fitOptions}
              minZoom={0.15}
              maxZoom={1.5}
              aria-label="Group access graph"
              proOptions={{ hideAttribution: true }}
              ariaLabelConfig={{
                'controls.zoomIn.ariaLabel': 'Zoom in',
                'controls.zoomOut.ariaLabel': 'Zoom out',
                'controls.fitView.ariaLabel': 'Fit view',
                'node.a11yDescription.default': 'Press Enter to select. Use arrow keys to move. Press Escape to cancel.',
                'edge.a11yDescription.default': 'Press Enter to select. Press Delete to disconnect.',
              }}
            >
              <FitCanvas groupIds={groupIds} />
              <Background color="#dde4ee" gap={22} size={1} />
              <Controls showInteractive={false} />
              <Panel position="top-left">
                <span className="canvas-badge">
                  <Shield size={12} />
                  Default deny
                </span>
              </Panel>
            </ReactFlow>

            {!groups.length && (
              <div className="graph-empty">
                <GitBranch size={24} />
                <b>No groups yet</b>
                <button type="button" className="button button-primary" onClick={onCreate}>
                  <Plus size={15} />
                  New group
                </button>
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
                    <button
                      type="button"
                      className="icon-button"
                      aria-label="Close group details"
                      onClick={clearSelection}
                    >
                      <X size={16} />
                    </button>
                  </div>
                  <div className="detail-metrics">
                    <div className="detail-metric">
                      <span>Peers</span>
                      <b className="mono">
                        {members.length}
                        {onlineMembers > 0 && <small> · {onlineMembers}</small>}
                      </b>
                    </div>
                    <div className="detail-metric">
                      <span>Outbound</span>
                      <b className="mono">{outboundIds.size}</b>
                    </div>
                    <div className="detail-metric">
                      <span>Inbound</span>
                      <b className="mono">{inboundIds.size}</b>
                    </div>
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
                    onChange={e =>
                      edit(
                        e.target.checked
                          ? [...rules, { from: selectedGroup.id, to: selectedGroup.id }]
                          : rules.filter(r => !(r.from === selectedGroup.id && r.to === selectedGroup.id)),
                      )
                    }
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
                          <span
                            className={`detail-dir-badge is-${mode}`}
                            title={mode === 'both' ? 'Bidirectional' : mode === 'out' ? 'Outbound' : 'Inbound'}
                          >
                            {mode === 'both' ? (
                              <ArrowLeftRight size={12} />
                            ) : mode === 'out' ? (
                              <ArrowUpRight size={12} />
                            ) : (
                              <ArrowDownLeft size={12} />
                            )}
                          </span>
                          <span className="detail-link-name" title={other.name}>
                            {other.name}
                          </span>
                        </li>
                      ))}
                    </ul>
                  ) : (
                    <p className="detail-empty-hint">No group links yet. Drag handles on the canvas to connect.</p>
                  )}
                </section>

                <section className="detail-section group-members">
                  <div className="detail-section-head">
                    <h3>
                      <Users size={12} />
                      Members
                    </h3>
                    <span className="badge mono">{members.length}</span>
                  </div>
                  {members.length ? (
                    <ul aria-label="Group members">
                      {members.map(peer => {
                        const enabled = peer.enabled !== false
                        const recent = isPeerOnline(peer, nowSec)
                        return (
                          <li className={`detail-member${enabled ? '' : ' is-disabled'}`} key={peer.id}>
                            <span
                              className={`connection-dot${!enabled ? ' is-paused' : recent ? ' is-online' : ''}`}
                              title={!enabled ? 'Disabled' : recent ? 'Recent handshake' : 'No recent handshake'}
                            />
                            <span className="detail-member-name" title={peer.name}>
                              {peer.name}
                            </span>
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
                  <Trash2 size={14} />
                  Delete group
                </button>
              </div>
            </>
          ) : selectedEdge ? (
            <>
              <div className="detail-scroll">
                <div className="panel-head">
                  <div>
                    <span className="eyebrow">LINK</span>
                    <h2>Access direction</h2>
                  </div>
                  <button
                    type="button"
                    className="icon-button"
                    aria-label="Close link details"
                    onClick={clearSelection}
                  >
                    <X size={16} />
                  </button>
                </div>

                <div className="selected-link">
                  <b>{nameOf(selectedEdge.source)}</b>
                  {selectedEdge.data?.bidirectional ? <ArrowLeftRight size={18} /> : <ArrowRight size={18} />}
                  <b>{nameOf(selectedEdge.target)}</b>
                </div>

                <div className="edge-direction-options">
                  <button
                    type="button"
                    className="button button-quiet"
                    aria-pressed={!selectedEdge.data?.bidirectional}
                    disabled={locked}
                    onClick={() => edit(setLinkDirection(rules, selectedEdge, 'forward'))}
                  >
                    <ArrowRight size={15} />
                    One way
                  </button>
                  <button
                    type="button"
                    className="button button-quiet"
                    aria-pressed={!!selectedEdge.data?.bidirectional}
                    disabled={locked}
                    onClick={() => edit(setLinkDirection(rules, selectedEdge, 'both'))}
                  >
                    <ArrowLeftRight size={15} />
                    Both ways
                  </button>
                  <button
                    type="button"
                    className="button button-quiet"
                    disabled={locked}
                    onClick={() => edit(setLinkDirection(rules, selectedEdge, 'reverse'))}
                  >
                    <RotateCcw size={14} />
                    Reverse
                  </button>
                </div>
              </div>

              <div className="detail-footer">
                <button
                  type="button"
                  className="button button-quiet danger-on-hover detail-delete"
                  disabled={locked}
                  onClick={removeSelected}
                >
                  <X size={14} />
                  Disconnect
                </button>
              </div>
            </>
          ) : (
            <div className="detail-scroll">
              <div className="panel-head">
                <h2>Groups</h2>
                <span className="badge mono">{groups.length}</span>
              </div>
              {groups.length ? (
                <div className="detail-group-list">
                  {groups.map(g => {
                    const count = peers.filter(p => p.group_id === g.id).length
                    const links = rules.filter(r => (r.from === g.id || r.to === g.id) && r.from !== r.to).length
                    return (
                      <button type="button" key={g.id} onClick={() => selectGroup(g.id)}>
                        <span className="detail-list-icon">
                          <GitBranch size={14} />
                        </span>
                        <div className="detail-list-copy">
                          <b title={g.name}>{g.name}</b>
                          <small>{links ? `${links} rules` : 'Isolated'}</small>
                        </div>
                        <span className="mono">{count}</span>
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
