import { memo, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  Background, BaseEdge, ConnectionMode, Controls, Handle, Panel, ReactFlow,
  getSmoothStepPath, useNodesInitialized, useNodesState, useReactFlow, useStore, type Connection, type EdgeProps, type NodeProps, type ReactFlowInstance,
} from '@xyflow/react'
import {
  ArrowDownLeft, ArrowLeftRight, ArrowRight, ArrowUpRight, Check, Copy, GitBranch,
  LayoutGrid, LoaderCircle, Plus, Power, RotateCcw, Shield, Trash2, Users, X,
} from 'lucide-react'
import type { components } from '../../api/schema'
import { copyText } from '../../clipboard'
import { autoLayout, buildEdges, connectionEnds, connectRules, disconnectRules, readLayout, readRules, rebaseRules, sameRules, saveLayout, setLinkDirection, SIDES, type GroupEdge, type GroupNode, type Rule } from './graph'

type Group = components['schemas']['Group']
type Peer = components['schemas']['Peer']
type Props = {
  conflict: { revision: number; groups: Group[] } | null; onResolveConflict: () => void
  groups: Group[]; peers: Peer[]; onCreate: () => void
  saving: boolean; uncertain: boolean; error: string
  onDelete: (group: Group) => void; onSavePolicy: (changes: { id: string; allowed: string[] }[]) => Promise<void>
  onReload: () => Promise<void>; onDirtyChange: (dirty: boolean) => void
  pendingPeers: ReadonlySet<string>; onAddPeer: (groupId: string) => void
  onTogglePeer: (peer: Peer) => void; onCopied: () => void; onCopyError: () => void
}
const GroupCard = memo(function GroupCard({ data, selected }: NodeProps<GroupNode>) {
  return <div className={`flow-node ${selected ? 'flow-node-selected' : ''}`}>
    {SIDES.map(side => <Handle key={side} id={side} type="source" position={side} aria-label={`${data.label} ${side} handle`} />)}
    <div className="flow-icon"><GitBranch size={17} /></div><strong title={data.label}>{data.label}</strong>
    <span>{data.members} peers</span>{data.internal && <Shield className="flow-internal" size={12} aria-label="Intra-group access allowed" />}
  </div>
})
function PolicyEdge({ id, sourceX, sourceY, targetX, targetY, sourcePosition, targetPosition, markerStart, markerEnd, style, data, selected }: EdgeProps<GroupEdge>) {
  const [path] = getSmoothStepPath({ sourceX, sourceY, targetX, targetY, sourcePosition, targetPosition, borderRadius: 14 })
  return <BaseEdge id={id} path={path} markerStart={markerStart} markerEnd={markerEnd} interactionWidth={24}
    style={{ ...style, stroke: selected ? '#2563eb' : '#8090a4', strokeWidth: selected ? 2 : 1.5, ...(data?.bidirectional ? {} : { strokeDasharray: '6 4', animation: 'policy-flow .7s linear infinite' }) }} />
}
const nodeTypes = { peerGroup: GroupCard }, edgeTypes = { groupLink: PolicyEdge }
const fitOptions = { padding: .35, maxZoom: 1 }
function FitCanvas({ groupIds }: { groupIds: string }) {
  const initialized = useNodesInitialized()
  const { fitView } = useReactFlow<GroupNode, GroupEdge>()
  const width = useStore(state => state.width), height = useStore(state => state.height)
  useEffect(() => {
    if (!initialized || !width || !height) return
    const frame = requestAnimationFrame(() => { void fitView(fitOptions) })
    return () => cancelAnimationFrame(frame)
  }, [initialized, width, height, groupIds, fitView])
  return null
}

export default function GroupsPage({
  groups, peers, onCreate, saving, uncertain, error, conflict, onResolveConflict,
  onDelete, onSavePolicy, onReload, onDirtyChange, pendingPeers, onAddPeer, onTogglePeer, onCopied, onCopyError,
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
  const [copiedPeerId, setCopiedPeerId] = useState<string | null>(null)
  const copyTimer = useRef<number | undefined>(undefined)
  useEffect(() => () => window.clearTimeout(copyTimer.current), [])
  const copyPeerIp = async (peer: Peer) => {
    if (await copyText(peer.ipv4)) {
      setCopiedPeerId(peer.id)
      window.clearTimeout(copyTimer.current)
      copyTimer.current = window.setTimeout(() => setCopiedPeerId(current => current === peer.id ? null : current), 1500)
      onCopied()
    } else {
      onCopyError()
    }
  }
  const startNode = useRef<string | null>(null), flow = useRef<ReactFlowInstance<GroupNode, GroupEdge> | null>(null)
  const positions = useRef(readLayout())
  const selectedGroup = groups.find(g => g.id === selectedGroupId)
  // Rebuild nearest-side handles from live positions during every drag.
  const edges = useMemo(() => buildEdges(rules, nodes).map(edge => ({ ...edge, selected: selectedEdges.includes(edge.id) })), [rules, nodes, selectedEdges])
  const selectedEdge = selectedEdges.length === 1 ? edges.find(e => e.id === selectedEdges[0]) : undefined
  const locked = saving || uncertain || !!conflict
  useEffect(() => { onDirtyChange(dirty || uncertain || !!conflict) }, [dirty, uncertain, conflict, onDirtyChange])
  useEffect(() => () => onDirtyChange(false), [onDirtyChange])
  useEffect(() => {
    const layout = autoLayout(groups.map(g => g.id))
    setNodes(current => groups.map(g => {
      const existing = current.find(node => node.id === g.id)
      let position = existing?.position ?? positions.current[g.id] ?? layout.get(g.id)!
      if (!existing && current.some(n => Math.abs(n.position.x - position.x) < 190 && Math.abs(n.position.y - position.y) < 90)) {
        position = { x: Math.max(...current.map(n => n.position.x)) + 240, y: position.y }
      }
      return { ...existing, id: g.id, type: 'peerGroup', position, deletable: false, selected: selectedGroupId === g.id,
        data: { label: g.name, members: peers.filter(p => p.group_id === g.id).length, internal: rules.some(r => r.from === g.id && r.to === g.id) } }
    }))
  }, [groups, peers, rules, selectedGroupId, setNodes])
  const groupIds = groups.map(g => g.id).join(',')
  const edit = useCallback((next: Rule[]) => { if (!locked) { if (draft === null) draftBase.current = serverRules; setDraft(next) } }, [locked, draft, serverRules])
  const onConnect = (connection: Connection) => {
    const { from, to } = connectionEnds(connection, startNode.current)
    startNode.current = null
    if (locked || !from || !to || from === to) return
    edit(connectRules(rules, from, to, both)); setSelectedEdges([])
  }
  const removeSelected = () => {
    if (locked) return
    edit(disconnectRules(rules, edges.filter(edge => selectedEdges.includes(edge.id)))); setSelectedEdges([])
  }
  const reload = async () => {
    try { await onReload(); setDraft(null); setSelectedEdges([]) }
    catch { /* The resource owner keeps the recovery error across navigation. */ }
  }
  const save = async () => {
    if (locked || !dirty) return
    const changed = groups.filter(g => !sameRules(serverRules.filter(r => r.from === g.id), rules.filter(r => r.from === g.id)))
    try {
      await onSavePolicy(changed.map(g => ({ id: g.id, allowed: rules.filter(r => r.from === g.id).map(r => r.to) })))
      setDraft(null)
    } catch { /* Pending/uncertain writes are rejected by the resource owner. */ }
  }
  const arrange = () => {
    const layout = autoLayout(groups.map(g => g.id))
    const next = nodes.map(n => ({ ...n, position: layout.get(n.id)! }))
    setNodes(next); saveLayout(next)
    requestAnimationFrame(() => { void flow.current?.fitView(fitOptions) })
  }
  const selectGroup = (id: string) => { setSelectedGroupId(id); setSelectedEdges([]) }
  const clearSelection = () => {
    setSelectedGroupId(null); setSelectedEdges([])
    setNodes(current => current.map(node => ({ ...node, selected: false })))
  }
  const groupName = (id: string) => groups.find(g => g.id === id)?.name ?? 'Removed group'
  const members = selectedGroup
    ? [...peers.filter(p => p.group_id === selectedGroup.id)].sort((a, b) => a.ipv4.localeCompare(b.ipv4, 'en', { numeric: true }))
    : []
  const nowSec = Date.now() / 1000
  const onlineMembers = members.filter(p => p.enabled !== false && nowSec - (p.last_handshake_unix ?? 0) < 180).length
  const selfAllowed = selectedGroup ? rules.some(r => r.from === selectedGroup.id && r.to === selectedGroup.id) : false
  const outboundIds = selectedGroup ? new Set(rules.filter(r => r.from === selectedGroup.id && r.to !== selectedGroup.id).map(r => r.to)) : new Set<string>()
  const inboundIds = selectedGroup ? new Set(rules.filter(r => r.to === selectedGroup.id && r.from !== selectedGroup.id).map(r => r.from)) : new Set<string>()
  const connectedGroups = selectedGroup
    ? groups
      .filter(g => g.id !== selectedGroup.id && (outboundIds.has(g.id) || inboundIds.has(g.id)))
      .map(g => {
        const out = outboundIds.has(g.id), inc = inboundIds.has(g.id)
        const mode: 'both' | 'out' | 'in' = out && inc ? 'both' : out ? 'out' : 'in'
        const edge = edges.find(e => (e.source === selectedGroup.id && e.target === g.id) || (e.source === g.id && e.target === selectedGroup.id))
        return { group: g, mode, edge }
      })
    : []
  const connectableGroups = selectedGroup
    ? groups.filter(g => g.id !== selectedGroup.id && (!outboundIds.has(g.id) || (both && !inboundIds.has(g.id))))
    : []
  return <div className="page-enter policy-page"><div className="page-heading"><div><h1>Groups</h1><span className="heading-count">{groups.length} groups</span></div><button className="button button-primary" onClick={onCreate} disabled={locked}><Plus size={16} />New group</button></div>
    {error && <div className="error-banner" role="alert"><span>{error}</span>{uncertain && <button onClick={() => void reload()} disabled={saving}>Reload policy</button>}</div>}
    {conflict && <section className="policy-conflict panel" aria-label="Policy conflict review"><h2>Review server changes</h2><p>Your draft is retained. Server policy changed while you were editing.</p>
      <div className="conflict-changes">{conflict.groups.filter(group => !sameRules(serverRules.filter(rule => rule.from === group.id), readRules(conflict.groups).filter(rule => rule.from === group.id))).map(group => <p key={group.id}><b>{group.name}</b><span>Server allows: {(group.allowed_groups ?? []).map(id => conflict.groups.find(group => group.id === id)?.name ?? id).join(', ') || 'None'}</span></p>)}{groups.filter(group => !conflict.groups.some(current => current.id === group.id)).map(group => <p key={group.id}><b>{group.name}</b><span>Deleted on server</span></p>)}</div>
      <div className="dialog-actions"><button className="button button-quiet" onClick={() => { setDraft(null); onResolveConflict() }}>Use server policy</button><button className="button button-primary" onClick={() => { const next = rebaseRules(draftBase.current, rules, conflict.groups); draftBase.current = readRules(conflict.groups); setDraft(next); onResolveConflict() }}>Reapply my edits for review</button></div>
    </section>}
    <div className="policy-workspace"><section className="graph-panel"><div className="graph-toolbar"><div className="graph-status"><span className={`status-dot ${dirty || uncertain ? 'status-pending' : ''}`} /><span>{uncertain ? 'Unconfirmed' : dirty ? 'Unsaved changes' : 'Policy canvas'}</span></div><div className="graph-actions"><button className="icon-button" title="Auto layout" aria-label="Auto layout" disabled={locked || !groups.length} onClick={arrange}><LayoutGrid size={16} /></button>{dirty && !uncertain && <button className="icon-button" title="Discard changes" aria-label="Discard changes" disabled={saving} onClick={() => { setDraft(null); setSelectedEdges([]) }}><RotateCcw size={16} /></button>}<button className="button button-primary compact" disabled={!dirty || locked} onClick={() => void save()}>{saving ? <LoaderCircle size={14} className="spin" /> : <Check size={14} />}{saving ? 'Saving' : 'Save'}</button></div></div>
      <div className="graph-canvas"><ReactFlow<GroupNode, GroupEdge> nodes={nodes} edges={edges} nodeTypes={nodeTypes} edgeTypes={edgeTypes}
        onInit={instance => { flow.current = instance }} onNodesChange={changes => {
          onNodesChange(changes)
          let selectedId: string | null = null
          for (const change of changes) if (change.type === 'select' && change.selected) selectedId = change.id
          if (selectedId) { setSelectedGroupId(selectedId); setSelectedEdges([]) }
          else if (changes.some(change => change.type === 'select' && !change.selected && change.id === selectedGroupId)) setSelectedGroupId(null)
        }}
        onEdgesChange={changes => {
          if (changes.some(change => change.type === 'select' && change.selected)) setSelectedGroupId(null)
          setSelectedEdges(current => {
            const ids = new Set(current)
            for (const change of changes) if (change.type === 'select') { if (change.selected) ids.add(change.id); else ids.delete(change.id) }
            return [...ids]
          })
        }} onConnectStart={(_, params) => { startNode.current = params.nodeId }} onConnect={onConnect} onConnectEnd={() => { startNode.current = null }}
        onNodeDragStop={(_, node) => saveLayout(nodes.map(n => n.id === node.id ? node : n))}
        connectionMode={ConnectionMode.Loose} nodesDraggable={!locked} nodesConnectable={!locked} edgesReconnectable={false}
        isValidConnection={connection => { const { from, to } = connectionEnds(connection, startNode.current); return !locked && from !== to && !sameRules(rules, connectRules(rules, from, to, both)) }}
        onNodeClick={(_, node) => selectGroup(node.id)} onPaneClick={clearSelection}
        onEdgeClick={(_, edge) => { setSelectedEdges([edge.id]); setSelectedGroupId(null) }}
        onBeforeDelete={async ({ edges: toRemove }) => { if (!locked && toRemove.length) { edit(disconnectRules(rules, toRemove)); setSelectedEdges([]) } return false }}
        deleteKeyCode={['Backspace', 'Delete']} fitView fitViewOptions={fitOptions} minZoom={.15} maxZoom={1.5} aria-label="Group access graph" proOptions={{ hideAttribution: true }}
        ariaLabelConfig={{ 'controls.zoomIn.ariaLabel': 'Zoom in', 'controls.zoomOut.ariaLabel': 'Zoom out', 'controls.fitView.ariaLabel': 'Fit view', 'node.a11yDescription.default': 'Press Enter to select. Use arrow keys to move. Press Escape to cancel.', 'edge.a11yDescription.default': 'Press Enter to select. Press Delete to disconnect.' }}>
        <FitCanvas groupIds={groupIds} /><Background color="#dce2ea" gap={22} size={1} /><Controls showInteractive={false} />
        <Panel position="top-left"><span className="canvas-badge"><Shield size={12} />Default deny</span></Panel>
        {selectedEdges.length > 0 && <Panel position="top-right"><button className="button button-quiet compact" disabled={locked} onClick={removeSelected}><X size={14} />Disconnect</button></Panel>}
        <Panel position="bottom-right"><div className="link-modes" role="group" aria-label="New link direction"><button aria-pressed={!both} disabled={locked} onClick={() => setBoth(false)} title="Drag from source to target"><ArrowRight size={16} />One way</button><button aria-pressed={both} disabled={locked} onClick={() => setBoth(true)}><ArrowLeftRight size={16} />Both ways</button></div></Panel>
      </ReactFlow>{!groups.length && <div className="graph-empty"><GitBranch size={26} /><b>No groups yet</b><button className="button button-primary" onClick={onCreate}><Plus size={15} />New group</button></div>}</div>
      <div className="graph-foot"><span>Drag a handle to connect</span><span className="mono">{edges.length} links</span></div>
    </section><aside className="panel group-detail">{selectedGroup ? <>
      <div className="detail-hero">
        <div className="detail-hero-head">
          <div className="detail-group-icon"><GitBranch size={17} /></div>
          <div className="detail-hero-title"><span className="eyebrow">GROUP</span><h2 title={selectedGroup.name}>{selectedGroup.name}</h2></div>
          <button className="icon-button" aria-label="Close group details" onClick={clearSelection}><X size={16} /></button>
        </div>
        <div className="detail-metrics">
          <div className="detail-metric"><span>Peers</span><b className="mono">{members.length}<small>{onlineMembers ? ` · ${onlineMembers} active` : ''}</small></b></div>
          <div className="detail-metric"><span>Outbound</span><b className="mono">{outboundIds.size}</b></div>
          <div className="detail-metric"><span>Inbound</span><b className="mono">{inboundIds.size}</b></div>
        </div>
      </div>

      <label className="intra-group-toggle">
        <div className="intra-group-copy">
          <span className="intra-group-label">Intra-group access</span>
          <small>Allow members to reach each other</small>
        </div>
        <input role="switch" type="checkbox" aria-label="Intra-group access" checked={selfAllowed} disabled={locked} onChange={e => edit(e.target.checked ? [...rules, { from: selectedGroup.id, to: selectedGroup.id }] : rules.filter(r => !(r.from === selectedGroup.id && r.to === selectedGroup.id)))} />
      </label>

      <section className="detail-section">
        <div className="detail-section-head">
          <h3>Connections</h3>
          <span className="badge mono">{connectedGroups.length}</span>
        </div>
        {connectedGroups.length ? <ul className="detail-links" aria-label="Group connections">{connectedGroups.map(({ group: other, mode, edge }) => (
          <li className="detail-link-row" key={other.id}>
            <button type="button" className="detail-link-main" onClick={() => { if (edge) { setSelectedEdges([edge.id]); setSelectedGroupId(null) } }}>
              <span className={`detail-dir-badge is-${mode}`} title={mode === 'both' ? 'Bidirectional' : mode === 'out' ? 'Outbound' : 'Inbound'}>
                {mode === 'both' ? <ArrowLeftRight size={12} /> : mode === 'out' ? <ArrowUpRight size={12} /> : <ArrowDownLeft size={12} />}
              </span>
              <span className="detail-link-name" title={other.name}>{other.name}</span>
            </button>
            <button type="button" className="icon-button tiny danger-on-hover" aria-label={`Disconnect ${other.name}`} title="Disconnect link" disabled={locked} onClick={() => edit(rules.filter(r => !((r.from === selectedGroup.id && r.to === other.id) || (r.from === other.id && r.to === selectedGroup.id))))}><X size={13} /></button>
          </li>
        ))}</ul> : <p className="detail-empty-hint">No group links yet. Drag handles or connect below.</p>}
        {connectableGroups.length > 0 && <div className="detail-connect-row">
          <select aria-label="Connect to group" value="" disabled={locked} onChange={e => { if (e.target.value) edit(connectRules(rules, selectedGroup.id, e.target.value, both)) }}>
            <option value="">+ Connect group ({both ? 'both ways' : 'one way'})…</option>
            {connectableGroups.map(g => <option key={g.id} value={g.id}>{g.name}</option>)}
          </select>
        </div>}
      </section>

      <section className="detail-section group-members">
        <div className="detail-section-head">
          <h3><Users size={12} />Members</h3>
          <button type="button" className="text-action detail-add-peer" onClick={() => onAddPeer(selectedGroup.id)}><Plus size={12} />Add peer</button>
        </div>
        {members.length ? <ul aria-label="Group members">{members.map(p => {
          const enabled = p.enabled !== false, pending = pendingPeers.has(p.id)
          const recent = enabled && nowSec - (p.last_handshake_unix ?? 0) < 180
          const copied = copiedPeerId === p.id
          return <li className={`detail-member${enabled ? '' : ' is-disabled'}`} key={p.id}>
            <div className="detail-member-info">
              <div className="detail-member-top">
                <span className={`connection-dot ${!enabled ? 'is-paused' : recent ? 'is-online' : ''}`} title={!enabled ? 'Disabled' : recent ? 'Recent handshake' : 'No recent handshake'} />
                <span className="detail-member-name" title={p.name}>{p.name}</span>
              </div>
              <span className="detail-member-ip mono">{p.ipv4}</span>
            </div>
            <div className="detail-member-actions">
              <button type="button" className={`icon-button tiny${copied ? ' is-copied' : ''}`} aria-label={`Copy IP for ${p.name}`} title={copied ? 'Copied' : 'Copy IP address'} onClick={() => void copyPeerIp(p)}>{copied ? <Check size={12} /> : <Copy size={12} />}</button>
              <button type="button" className={`icon-button tiny detail-member-toggle${enabled ? ' is-enabled' : ''}`} aria-label={`${enabled ? 'Disable' : 'Enable'} peer ${p.name}`} title={`${enabled ? 'Disable' : 'Enable'} peer`} disabled={pending} onClick={() => onTogglePeer(p)}>{pending ? <LoaderCircle size={12} className="spin" /> : <Power size={12} />}</button>
            </div>
          </li>
        })}</ul> : <p className="group-members-empty">No peers in this group</p>}
      </section>

      <div className="detail-footer">
        <button className="button button-quiet danger-on-hover detail-delete" disabled={locked || dirty} title={dirty ? 'Save or discard policy changes first' : undefined} onClick={() => onDelete(selectedGroup)}><Trash2 size={14} />Delete group</button>
      </div>
    </> : selectedEdge ? <>
      <div className="panel-head"><div><span className="eyebrow">LINK</span><h2>Access direction</h2></div><button className="icon-button" aria-label="Close link details" onClick={clearSelection}><X size={16} /></button></div>
      <div className="selected-link"><b>{groupName(selectedEdge.source)}</b>{selectedEdge.data?.bidirectional ? <ArrowLeftRight size={20} /> : <ArrowRight size={20} />}<b>{groupName(selectedEdge.target)}</b></div>
      <div className="edge-direction-options"><button className="button button-quiet" aria-pressed={!selectedEdge.data?.bidirectional} disabled={locked} onClick={() => edit(setLinkDirection(rules, selectedEdge, 'forward'))}><ArrowRight size={16} />One way</button><button className="button button-quiet" aria-pressed={!!selectedEdge.data?.bidirectional} disabled={locked} onClick={() => edit(setLinkDirection(rules, selectedEdge, 'both'))}><ArrowLeftRight size={16} />Both ways</button><button className="button button-quiet" disabled={locked} onClick={() => edit(setLinkDirection(rules, selectedEdge, 'reverse'))}><RotateCcw size={15} />Reverse</button></div>
      <div className="detail-footer"><button className="button button-quiet danger-on-hover detail-delete" disabled={locked} onClick={removeSelected}><X size={14} />Disconnect</button></div>
    </> : <>
      <div className="panel-head"><h2>Groups</h2><span className="badge mono">{groups.length}</span></div>
      <div className="detail-group-list">{groups.map(g => {
        const count = peers.filter(p => p.group_id === g.id).length
        const links = rules.filter(r => (r.from === g.id || r.to === g.id) && r.from !== r.to).length
        return <button key={g.id} onClick={() => selectGroup(g.id)}>
          <span className="detail-list-icon"><GitBranch size={14} /></span>
          <div className="detail-list-copy"><b title={g.name}>{g.name}</b><small>{links ? `${links} rules` : 'Isolated'}</small></div>
          <span className="mono">{count}</span>
        </button>
      })}</div>
      <div className="detail-placeholder"><GitBranch size={23} /><p>Select a group or link to inspect</p></div>
    </>}</aside></div>
  </div>
}
