import { useEffect, useRef, useState } from 'react'
import { Check, LoaderCircle } from 'lucide-react'
import { hubAddressFromSubnet, validateDefaults, type NetworkSettings } from '../types'

type Props = {
  settings: NetworkSettings
  savedVersion: number
  saving: boolean
  error: string
  onSave: (defaults: Pick<NetworkSettings, 'endpoint' | 'persistent_keepalive'>) => Promise<void>
}

export default function SettingsPage({ settings, savedVersion, saving, error, onSave }: Props) {
  const [endpoint, setEndpoint] = useState(settings.endpoint)
  const [keepalive, setKeepalive] = useState(String(settings.persistent_keepalive))
  const [validationError, setValidationError] = useState('')
  const previous = useRef(settings)
  const previousVersion = useRef(savedVersion)

  useEffect(() => {
    const wasClean =
      endpoint === previous.current.endpoint && keepalive === String(previous.current.persistent_keepalive)
    if (savedVersion !== previousVersion.current || wasClean) {
      setEndpoint(settings.endpoint)
      setKeepalive(String(settings.persistent_keepalive))
    }
    previous.current = settings
    previousVersion.current = savedVersion
  }, [settings.endpoint, settings.persistent_keepalive, savedVersion])

  const submit = async (event: React.FormEvent) => {
    event.preventDefault()
    if (saving) return
    const invalid = validateDefaults(endpoint, keepalive)
    if (invalid) {
      setValidationError(invalid)
      return
    }
    setValidationError('')
    await onSave({ endpoint: endpoint.trim(), persistent_keepalive: Number(keepalive) })
  }

  const unchanged = endpoint === settings.endpoint && keepalive === String(settings.persistent_keepalive)

  return (
    <div className="page-view settings-view">
      <section className="panel settings-panel">
        <div className="settings-section">
          <div className="panel-head">
            <h2>Network</h2>
            <span className="badge">Read only</span>
          </div>
          <label className="form-label">
            Subnet
            <input value={settings.subnet} readOnly />
          </label>
          <div className="address-map">
            <span>
              Hub <code>{hubAddressFromSubnet(settings.subnet)}</code>
            </span>
            <span>
              Peers <code>.2–.254</code>
            </span>
            <span>
              Capacity <code>253</code>
            </span>
          </div>
        </div>

        <form className="stack-form settings-form" onSubmit={e => void submit(e)}>
          <h2>Client defaults</h2>
          <label className="form-label">
            Endpoint
            <input
              value={endpoint}
              onChange={e => setEndpoint(e.target.value)}
              placeholder="vpn.example.com:51820"
              required
              spellCheck={false}
            />
          </label>
          <label className="form-label">
            Keepalive <span>seconds</span>
            <input
              type="number"
              min="0"
              max="65535"
              step="1"
              value={keepalive}
              onChange={e => setKeepalive(e.target.value)}
              required
            />
          </label>
          <p className="field-note">Applies to new configurations. Update existing clients manually.</p>
          {(validationError || error) && (
            <div className="form-error" role="alert">
              {validationError || error}
            </div>
          )}
          <div className="dialog-actions">
            <button className="button button-primary" disabled={saving || unchanged}>
              {saving ? <LoaderCircle size={15} className="spin" /> : <Check size={15} />}
              {saving ? 'Saving…' : 'Save changes'}
            </button>
          </div>
        </form>
      </section>
    </div>
  )
}
