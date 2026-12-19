import { useState } from 'react'
import { LoaderCircle, Network, Plus } from 'lucide-react'
import { ApiError, mutationFailure, setupApi } from '../api/client'
import { isPrivateSubnet, validateDefaults, type NetworkSettings } from '../types'

export default function SetupPage({ onConfigured }: { onConfigured: (settings: NetworkSettings) => void }) {
  const [subnet, setSubnet] = useState('10.10.10.0/24')
  const [endpoint, setEndpoint] = useState('')
  const [keepalive, setKeepalive] = useState('25')
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState('')

  const submit = async (event: React.FormEvent) => {
    event.preventDefault()
    const invalid = !isPrivateSubnet(subnet)
      ? 'Use a private IPv4 /24, such as 10.10.10.0/24.'
      : validateDefaults(endpoint, keepalive)
    if (invalid) {
      setError(invalid)
      return
    }
    setSaving(true)
    setError('')
    try {
      const created = await setupApi.create({
        subnet: subnet.trim(),
        endpoint: endpoint.trim(),
        persistent_keepalive: Number(keepalive),
      })
      onConfigured(created)
    } catch (e) {
      if (e instanceof ApiError && e.status === 409) {
        try {
          const status = await setupApi.get()
          if (status.configured && status.settings) {
            onConfigured(status.settings)
            return
          }
        } catch {
          /* Preserve conflict below. */
        }
        setError('Setup is already in progress. Refresh to check the network.')
      } else {
        setError(e instanceof ApiError ? e.message : mutationFailure(e, 'Unable to save settings.'))
      }
    } finally {
      setSaving(false)
    }
  }

  return (
    <main className="auth-screen">
      <div className="auth-card setup-card">
        <div className="brand">
          <div className="brand-mark">
            <Network size={18} strokeWidth={2.4} />
          </div>
          <span>WireHub</span>
        </div>

        <div className="auth-heading">
          <span className="eyebrow">INITIAL SETUP</span>
          <h1>Create your network.</h1>
        </div>

        <form className="stack-form" onSubmit={e => void submit(e)}>
          <label className="form-label">
            Subnet <span>private IPv4 /24</span>
            <input
              value={subnet}
              onChange={e => setSubnet(e.target.value)}
              placeholder="10.10.10.0/24"
              required
              spellCheck={false}
            />
          </label>

          <div className="address-map">
            <span>
              Hub <code>.1</code>
            </span>
            <span>
              Peers <code>.2–.254</code>
            </span>
            <span>
              Capacity <code>253</code>
            </span>
          </div>

          <p className="field-note">Subnet is permanent. Choose a range that does not overlap your LAN.</p>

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

          {error && (
            <div className="form-error" role="alert">
              {error}
            </div>
          )}

          <button className="button button-primary auth-submit" disabled={saving}>
            {saving ? <LoaderCircle size={15} className="spin" /> : <Plus size={15} />}
            {saving ? 'Creating…' : 'Create network'}
          </button>
        </form>
      </div>
    </main>
  )
}
