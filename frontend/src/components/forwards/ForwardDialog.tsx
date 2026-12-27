import { useEffect, useRef, useState, type FormEvent } from 'react'
import { LoaderCircle } from 'lucide-react'
import {
  hubAddressFromSubnet, parseForwardAccess, serializeForwardAccess,
  type Forward, type Group, type NewForward, type Peer,
} from '../../types'
import Dialog from '../Dialog'

type Snapshot = { status: 'loading' | 'reload' } | { status: 'ready'; revision: number | null }

type Props = {
  forwardId?: string
  groups: Group[]
  peers: Peer[]
  forwards: Forward[]
  subnet: string
  onLoad: (id: string) => Promise<{ forward: Forward; revision: number } | null>
  onSave: (body: NewForward, edit?: { id: string; revision: number }) => Promise<{ ok: true } | { ok: false; error: string; reload: boolean }>
  onClose: () => void
}

const isPort = (n: number) => Number.isInteger(n) && n >= 1 && n <= 65535

export default function ForwardDialog({ forwardId, groups, peers, forwards, subnet, onLoad, onSave, onClose }: Props) {
  const editing = forwardId !== undefined
  const [draft, setDraft] = useState<NewForward>(() => ({
    name: '', protocol: 'tcp', target_peer_id: peers[0]?.id ?? '', listen_port: 0, target_port: 0, allowed_group_ids: [],
  }))
  const [snapshot, setSnapshot] = useState<Snapshot>(editing ? { status: 'loading' } : { status: 'ready', revision: null })
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState('')
  const [reloadVersion, setReloadVersion] = useState(0)
  const savingRef = useRef(false)
  const mountedRef = useRef(true)
  const rememberedGroupsRef = useRef<string[]>([])

  useEffect(() => () => { mountedRef.current = false }, [])

  useEffect(() => {
    if (!forwardId) return
    let active = true
    setSnapshot({ status: 'loading' })
    setError('')
    void onLoad(forwardId)
      .then(result => {
        if (!active || !result) return
        const { id: _, ...body } = result.forward
        setDraft(body)
        setSnapshot({ status: 'ready', revision: result.revision })
      })
      .catch(cause => {
        if (!active) return
        setError(cause instanceof Error ? cause.message : 'Unable to load forward. Close and reopen to retry.')
        setSnapshot({ status: 'reload' })
      })
    return () => { active = false }
  }, [forwardId, reloadVersion, onLoad])

  const change = <K extends keyof NewForward>(key: K, value: NewForward[K]) => setDraft(prev => ({ ...prev, [key]: value }))
  const duplicatePort = forwards.some(f => f.id !== forwardId && f.protocol === draft.protocol && f.listen_port === draft.listen_port)
  const loading = snapshot.status === 'loading'
  const locked = saving || snapshot.status !== 'ready'
  const access = parseForwardAccess(draft.allowed_group_ids)

  const setAccessMode = (kind: 'groups' | 'all') => {
    if (kind === 'all') {
      if (access.kind === 'groups') rememberedGroupsRef.current = access.groupIds
      change('allowed_group_ids', serializeForwardAccess({ kind: 'all' }))
    } else {
      change('allowed_group_ids', serializeForwardAccess({ kind: 'groups', groupIds: rememberedGroupsRef.current }))
    }
  }

  const peerCounts = new Map<string, number>()
  for (const peer of peers) peerCounts.set(peer.group_id, (peerCounts.get(peer.group_id) ?? 0) + 1)

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    if (savingRef.current || snapshot.status !== 'ready') return
    if (!draft.name.trim()) { setError('Enter a name.'); return }
    if (duplicatePort) { setError(`${draft.protocol.toUpperCase()} port ${draft.listen_port} is already in use.`); return }
    if (!isPort(draft.listen_port) || !isPort(draft.target_port) || !draft.target_peer_id) return
    const edit = forwardId !== undefined && snapshot.revision !== null ? { id: forwardId, revision: snapshot.revision } : undefined
    if (editing && !edit) return

    savingRef.current = true; setSaving(true); setError('')
    try {
      const result = await onSave({ ...draft, name: draft.name.trim() }, edit)
      if (!mountedRef.current || result.ok) return
      setError(result.error)
      if (result.reload) setSnapshot({ status: 'reload' })
    } finally {
      savingRef.current = false
      if (mountedRef.current) setSaving(false)
    }
  }

  return (
    <Dialog title={editing ? 'Edit forward' : 'New forward'} onClose={onClose} locked={saving}>
      <form className="stack-form" onSubmit={event => void submit(event)}>
        <fieldset className="form-fields" disabled={locked}>
          <label className="form-label">Name
            <input value={draft.name} onChange={e => change('name', e.target.value)} placeholder="Internal docs" required maxLength={128} />
          </label>
          <div className="forward-entry-preview">
            <span>Hub entry</span>
            <b className="mono">{hubAddressFromSubnet(subnet)}:{draft.listen_port || 'port'}</b>
          </div>
          <div className="form-row">
            <label className="form-label">Protocol
              <select aria-label="Protocol" value={draft.protocol} onChange={e => change('protocol', e.target.value)}>
                <option value="tcp">TCP</option><option value="udp">UDP</option>
              </select>
            </label>
            <label className="form-label">Hub port
              <input
                type="number" min="1" max="65535" step="1" value={draft.listen_port || ''}
                onChange={e => change('listen_port', Number(e.target.value))} placeholder="8080" required
                aria-invalid={duplicatePort} aria-describedby={duplicatePort ? 'forward-port-error' : undefined}
              />
            </label>
          </div>
          {duplicatePort && <div className="field-warning" id="forward-port-error" role="alert">{draft.protocol.toUpperCase()} port {draft.listen_port} is already in use.</div>}
          <label className="form-label">Target peer
            <select aria-label="Target peer" value={draft.target_peer_id} onChange={e => change('target_peer_id', e.target.value)} required>
              <option value="" disabled>Select a peer</option>
              {peers.map(peer => <option value={peer.id} key={peer.id}>{peer.name} · {peer.ipv4}</option>)}
            </select>
          </label>
          <label className="form-label">Target port
            <input type="number" min="1" max="65535" step="1" value={draft.target_port || ''} onChange={e => change('target_port', Number(e.target.value))} placeholder="8000" required />
          </label>
          <fieldset className="group-chooser">
            <div className="group-chooser-head">
              <legend>Allowed groups</legend>
              <div className="scope-switch" role="group" aria-label="Forward access scope">
                <button type="button" aria-pressed={access.kind === 'groups'} onClick={() => setAccessMode('groups')}>Selected groups</button>
                <button type="button" aria-pressed={access.kind === 'all'} onClick={() => setAccessMode('all')}>All peers</button>
              </div>
            </div>
            {access.kind === 'all' ? (
              <p className="scope-note">Every enabled peer can access this service, regardless of group (including future groups).</p>
            ) : (
              groups.map(group => (
                <label key={group.id} className="check-row">
                  <input
                    type="checkbox" checked={access.groupIds.includes(group.id)}
                    onChange={e => change('allowed_group_ids', e.target.checked ? [...access.groupIds, group.id] : access.groupIds.filter(id => id !== group.id))}
                  />
                  <span>{group.name}</span><small>{peerCounts.get(group.id) ?? 0} peers</small>
                </label>
              ))
            )}
          </fieldset>
          <p className="field-note">Internal access only. Allowed peers can access this service without direct access to the target’s group.</p>
          {access.kind === 'groups' && !access.groupIds.length && <p className="field-warning">No groups selected. This forward will block all access.</p>}
        </fieldset>
        {error && (
          <div className="form-error" role="alert">
            <span>{error}</span>
            {editing && (
              <button type="button" className="text-action" disabled={saving || loading} onClick={() => setReloadVersion(v => v + 1)}>
                Reload and discard edits
              </button>
            )}
          </div>
        )}
        <div className="dialog-actions">
          <button type="button" className="button button-quiet" disabled={saving} onClick={onClose}>Cancel</button>
          <button className="button button-primary" disabled={locked || !peers.length || duplicatePort}>
            {saving && <LoaderCircle size={15} className="spin" />}
            {loading ? 'Loading…' : saving ? (editing ? 'Saving…' : 'Creating…') : editing ? 'Save changes' : 'Create'}
          </button>
        </div>
      </form>
    </Dialog>
  )
}
