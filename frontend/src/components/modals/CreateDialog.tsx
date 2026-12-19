import { useState } from 'react'
import { KeyRound, LoaderCircle, Network } from 'lucide-react'
import { client, mutationFailure } from '../../api/client'
import Dialog from '../Dialog'
import type { Group, Provision } from '../../types'

type Props = {
  kind: 'peer' | 'group'
  defaultGroupId?: string
  groups: Group[]
  session: number
  isSessionCurrent: (session: number) => boolean
  onClose: () => void
  onCreated: (value: Group | Provision) => void
}

export default function CreateDialog({
  kind,
  defaultGroupId,
  groups,
  session,
  isSessionCurrent,
  onClose,
  onCreated,
}: Props) {
  const [name, setName] = useState('')
  const [groupId, setGroupId] = useState(
    defaultGroupId && groups.some(g => g.id === defaultGroupId) ? defaultGroupId : (groups[0]?.id ?? ''),
  )
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState('')

  const submit = async (event: React.FormEvent) => {
    event.preventDefault()
    if (saving) return
    if (!name.trim()) {
      setError('Enter a name.')
      return
    }
    setSaving(true)
    setError('')
    try {
      if (kind === 'peer') {
        const r = await client.POST('/api/peers', { body: { name: name.trim(), group_id: groupId } })
        const status = r.response.status
        const failure: unknown = r.error
        if (r.error || !r.data) {
          const detail =
            typeof failure === 'string'
              ? failure.trim()
              : failure && typeof failure === 'object' && 'message' in failure
                ? String(failure.message)
                : ''
          const known = /^(address pool exhausted|peer conflict|peer name already exists\.?|name already exists\.?|setup required)$/i.test(
            detail,
          )
          throw new Error(
            known
              ? detail
              : status === 409
                ? 'Unable to create peer. Refresh peers and check network settings before retrying.'
                : 'Creation unconfirmed. Refresh peers before retrying.',
          )
        }
        if (isSessionCurrent(session)) onCreated(r.data)
      } else {
        const r = await client.POST('/api/groups', { body: { name: name.trim() } })
        const status = r.response.status
        if (r.error || !r.data) {
          throw new Error(
            status === 409 ? 'Group name already exists.' : 'Creation unconfirmed. Refresh groups before retrying.',
          )
        }
        if (isSessionCurrent(session)) onCreated(r.data)
      }
    } catch (e) {
      if (isSessionCurrent(session)) setError(mutationFailure(e, 'Result unconfirmed. Refresh before retrying.'))
    } finally {
      if (isSessionCurrent(session)) setSaving(false)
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
