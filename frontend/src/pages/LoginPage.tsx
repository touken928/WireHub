import { ArrowUpRight, KeyRound, LoaderCircle, Network, Shield } from 'lucide-react'

type Props = {
  token: string
  setToken: (value: string) => void
  onSubmit: (event: React.FormEvent) => void
  error: string
  busy: boolean
}

export default function LoginPage({ token, setToken, onSubmit, error, busy }: Props) {
  return (
    <main className="auth-screen">
      <div className="auth-card">
        <div className="brand">
          <div className="brand-mark">
            <Network size={18} strokeWidth={2.4} />
          </div>
          <span>WireHub</span>
        </div>

        <div className="auth-heading">
          <span className="eyebrow">NETWORK CONTROL</span>
          <h1>
            Your network.
            <br />
            <span>Your rules.</span>
          </h1>
        </div>

        <form className="stack-form" onSubmit={onSubmit}>
          <div className="form-group">
            <label className="form-label" htmlFor="token">
              Access token
            </label>
            <div className="token-field">
              <KeyRound size={16} />
              <input
                id="token"
                type="password"
                autoComplete="off"
                placeholder="Enter admin token"
                value={token}
                onChange={e => setToken(e.target.value)}
                required
                aria-invalid={!!error}
                aria-describedby={error ? 'login-error' : 'token-note'}
              />
            </div>
          </div>

          {error && (
            <div className="form-error" id="login-error" role="alert">
              {error}
            </div>
          )}

          <button className="button button-primary auth-submit" disabled={busy || !token.trim()}>
            {busy ? <LoaderCircle size={15} className="spin" /> : <ArrowUpRight size={15} />}
            {busy ? 'Connecting…' : 'Connect'}
          </button>
        </form>

        <p className="auth-note" id="token-note">
          <Shield size={13} />
          <span>Token stays in this session.</span>
        </p>
      </div>
      <span className="auth-footer">WIREGUARD / PRIVATE NETWORK</span>
    </main>
  )
}
