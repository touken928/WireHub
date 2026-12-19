import type { ReactNode } from 'react'
import {
  ArrowLeftRight,
  Check,
  CircleAlert,
  Gauge,
  GitBranch,
  LogOut,
  Menu,
  Network,
  Radio,
  RefreshCw,
  Settings2,
} from 'lucide-react'
import { PAGE_TITLES, type Page, type RuntimeStatus } from '../../types'

type Props = {
  page: Page
  onNavigate: (page: Page) => void
  mobileNav: boolean
  setMobileNav: (open: boolean) => void
  subnet?: string
  peerCount: number
  groupCount: number
  forwardCount: number
  runtime: RuntimeStatus | null
  runtimeError: string
  sampledAt: Date | null
  busy: boolean
  error: string
  toast: string
  headerMeta?: ReactNode
  headerAction?: ReactNode
  onRefresh: () => void
  onSignOut: () => void
  children: ReactNode
}

export default function AppShell({
  page,
  onNavigate,
  mobileNav,
  setMobileNav,
  subnet,
  peerCount,
  groupCount,
  forwardCount,
  runtime,
  runtimeError,
  sampledAt,
  busy,
  error,
  toast,
  headerMeta,
  headerAction,
  onRefresh,
  onSignOut,
  children,
}: Props) {
  const runtimeHealthy =
    !runtimeError && !!runtime && runtime.ready && runtime.applied_revision === runtime.persisted_revision
  const runtimeLabel = runtimeError
    ? 'Status unavailable'
    : !runtime
      ? 'Checking runtime'
      : !runtime.ready
        ? 'Runtime unavailable'
        : runtime.applied_revision !== runtime.persisted_revision
          ? 'Activating configuration'
          : 'Runtime ready'
  const runtimeDetail =
    runtimeError ||
    (runtime?.last_activation_error
      ? 'Activation recovery running'
      : sampledAt
        ? `Updated ${sampledAt.toLocaleTimeString('en-US', { hour12: false })}`
        : 'Awaiting telemetry')

  return (
    <div className="app-shell">
      <a className="skip-link" href="#main-content">
        Skip to content
      </a>

      <aside className={`sidebar${mobileNav ? ' sidebar-open' : ''}`}>
        <div className="sidebar-brand">
          <div className="brand">
            <div className="brand-mark">
              <Network size={18} strokeWidth={2.4} />
            </div>
            <span>WireHub</span>
          </div>
        </div>

        <div className="sidebar-network">
          <Radio size={15} className="sidebar-network-icon" />
          <div className="sidebar-network-copy">
            <strong>Private network</strong>
            <small className="mono">{subnet ?? 'WireGuard'}</small>
          </div>
        </div>

        <nav id="main-navigation" className="sidebar-nav" aria-label="Main navigation">
          <NavItem active={page === 'overview'} icon={<Gauge size={16} />} label="Overview" onClick={() => onNavigate('overview')} />
          <NavItem active={page === 'peers'} icon={<Network size={16} />} label="Peers" count={peerCount} onClick={() => onNavigate('peers')} />
          <NavItem active={page === 'groups'} icon={<GitBranch size={16} />} label="Groups" count={groupCount} onClick={() => onNavigate('groups')} />
          <NavItem active={page === 'forwards'} icon={<ArrowLeftRight size={16} />} label="Forwards" count={forwardCount} onClick={() => onNavigate('forwards')} />
          <NavItem active={page === 'settings'} icon={<Settings2 size={16} />} label="Settings" onClick={() => onNavigate('settings')} />
        </nav>

        <div className="sidebar-footer">
          <div className="runtime-card" role="status" title={runtimeDetail}>
            <span className={`status-dot${runtimeHealthy ? ' is-ready' : ' is-pending'}`} />
            <div className="runtime-copy">
              <b>{runtimeLabel}</b>
              <small>{runtimeDetail}</small>
            </div>
          </div>

          <button type="button" className="signout-button" onClick={onSignOut}>
            <div className="signout-copy">
              <b>Administrator</b>
              <small>Sign out</small>
            </div>
            <LogOut size={15} />
          </button>
        </div>
      </aside>

      {mobileNav && <button type="button" aria-label="Close menu" className="mobile-scrim" onClick={() => setMobileNav(false)} />}

      <main className="main-area">
        <header className="page-header">
          <div className="page-header-left">
            <button
              type="button"
              className="icon-button mobile-menu"
              aria-label="Open navigation"
              aria-controls="main-navigation"
              aria-expanded={mobileNav}
              onClick={() => setMobileNav(true)}
            >
              <Menu size={18} />
            </button>
            <h1>{PAGE_TITLES[page]}</h1>
            {headerMeta && <div className="header-meta">{headerMeta}</div>}
          </div>

          <div className="page-header-actions">
            {headerAction}
            <button
              type="button"
              className="icon-button"
              aria-label="Refresh data"
              title="Refresh data"
              onClick={onRefresh}
              disabled={busy}
            >
              <RefreshCw size={16} className={busy ? 'spin' : ''} />
            </button>
          </div>
        </header>

        <div className="page-body" id="main-content" tabIndex={-1}>
          {error && (
            <div className="error-banner" role="alert">
              <CircleAlert size={16} />
              <span>{error}</span>
              <button type="button" onClick={onRefresh}>
                Retry
              </button>
            </div>
          )}
          {children}
        </div>
      </main>

      {toast && (
        <div className="toast" role="status">
          <Check size={15} />
          <span>{toast}</span>
        </div>
      )}
    </div>
  )
}

function NavItem({
  active,
  icon,
  label,
  count,
  onClick,
}: {
  active: boolean
  icon: ReactNode
  label: string
  count?: number
  onClick: () => void
}) {
  return (
    <button
      type="button"
      className={`nav-item${active ? ' active' : ''}`}
      aria-current={active ? 'page' : undefined}
      onClick={onClick}
    >
      {icon}
      <span>{label}</span>
      {count !== undefined && <small className="mono">{count}</small>}
    </button>
  )
}
