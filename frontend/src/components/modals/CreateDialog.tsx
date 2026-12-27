import { useEffect, useRef, useState, type FormEvent } from 'react'
import { KeyRound, LoaderCircle, Network } from 'lucide-react'
import Dialog from '../Dialog'
import type { Group } from '../../types'

type Props = {
  kind: 'peer' | 'group'
  groups: Group[]
  onCreatePeer: (name: string, groupId: string) => Promise<void>
  onCreateGroup: (name: string) => Promise<void>
  onClose: () => void
}

export default function CreateDialog({ kind, groups, onCreatePeer, onCreateGroup, onClose }: Props) {
  const [name, setName] = useState('')
  const [groupId, setGroupId] = useState(groups[0]?.id ?? '')
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState('')
  const mountedRef = useRef(true)

  useEffect(() => () => {
    mountedRef.current = false
  }, [])

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    if (saving) return
    const trimmed = name.trim()
    if (!trimmed) {
      setError('Enter a name.')
      return
    }
    setSaving(true)
    setError('')
    try {
      if (kind === 'peer') await onCreatePeer(trimmed, groupId)
      else await onCreateGroup(trimmed)
    } catch (e) {
      if (mountedRef.current) setError(e instanceof Error ? e.message : 'Result unconfirmed. Refresh before retrying.')
    } finally {
      if (mountedRef.current) setSaving(false)
    }
  }

  return (
    <Dialog
      title={kind === 'peer' ? 'New peer' : 'New group'}
      onClose={onClose}
      locked={saving}
      className={kind === 'peer' ? 'create-peer-dialog' : ''}
    >
      {kind === 'peer' && (
        <div className="peer-dialog-intro">
          <span className="peer-dialog-symbol">
            <Network size={18} />
          </span>
          <div>
            <h3>Connect a device</h3>
            <p>Name your device and choose its access group.</p>
          </div>
        </div>
      )}

      <form className="stack-form" onSubmit={e => void submit(e)}>
        <fieldset className="form-fields" disabled={saving}>
          <label className="form-label">
            Name
            <input
              value={name}
              onChange={e => setName(e.target.value)}
              placeholder={kind === 'peer' ? 'MacBook Pro' : 'Engineering'}
              required
              maxLength={128}
            />
          </label>

          {kind === 'peer' && (
            <>
              <label className="form-label">
                Group
                <select aria-label="Group" value={groupId} onChange={e => setGroupId(e.target.value)} required>
                  <option value="" disabled>
                    Select a group
                  </option>
                  {groups.map(g => (
                    <option value={g.id} key={g.id}>
                      {g.name}
                    </option>
                  ))}
                </select>
              </label>
              <div className="peer-create-note">
                <KeyRound size={15} />
                <p>
                  Next, scan a QR code or download your configuration.
                  <span>The private key is shown only once.</span>
                </p>
              </div>
              {!groups.length && <div className="field-warning">Create a group first.</div>}
            </>
          )}
        </fieldset>

        {error && (
          <div className="form-error" role="alert">
            {error}
          </div>
        )}

        <div className="dialog-actions">
          <button type="button" className="button button-quiet" disabled={saving} onClick={onClose}>
            Cancel
          </button>
          <button className="button button-primary" disabled={saving || (kind === 'peer' && !groups.length)}>
            {saving && <LoaderCircle size={15} className="spin" />}
            {saving ? 'Creating…' : 'Create'}
          </button>
        </div>
      </form>
    </Dialog>
  )
}
