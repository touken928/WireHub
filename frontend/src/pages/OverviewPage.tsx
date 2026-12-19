import type { ReactNode } from 'react'
import { Activity, ArrowLeftRight, ArrowUpRight, Gauge, Network, Plus, Shield } from 'lucide-react'
import TrafficChart from '../components/TrafficChart'
import PeerTraffic from '../components/peers/PeerTraffic'
import type { Traffic } from '../useTraffic'
import {
  formatBytes,
  formatRate,
  hubAddressFromSubnet,
  isPeerOnline,
  timeAgo,
  type NetworkSettings,
  type Page,
  type Peer,
} from '../types'

type Props = {
  peers: Peer[]
  stats: { online: number; transferred: number }
  traffic: Traffic
  settings: NetworkSettings | null
  setPage: (page: Page) => void
}

export default function OverviewPage({ peers, stats, traffic, settings, setPage }: Props) {
  const sortedPeers = [...peers].sort((a, b) => a.ipv4.localeCompare(b.ipv4, 'en', { numeric: true }))
  const rateFoot =
    traffic.status === 'paused'
      ? 'Paused while tab is hidden'
      : traffic.status === 'reconnecting'
        ? 'Reconnecting · last known rate'
        : traffic.status === 'connecting'
          ? 'Connecting · awaiting samples'
          : traffic.rate === null
            ? 'Collecting fresh samples'
            : 'Updated every second'

  const feedLabel =
    traffic.status === 'live'
      ? '1 s refresh'
      : traffic.status === 'paused'
        ? 'Paused'
        : traffic.status === 'reconnecting'
          ? 'Reconnecting…'
          : 'Connecting…'

  return (
    <div className="page-view overview-view">
      <section className="metric-grid" aria-label="Network metrics">
        <Metric icon={<Network size={15} />} label="Peers" value={String(peers.length).padStart(2, '0')} foot="Configured devices" />
        <Metric icon={<Activity size={15} />} label="Recent handshakes" value={String(stats.online).padStart(2, '0')} foot="Last 3 minutes" />
        <Metric icon={<ArrowLeftRight size={15} />} label="Transferred" value={formatBytes(stats.transferred)} foot="Counted once per transfer" />
        <Metric icon={<Gauge size={15} />} label="Current rate" value={traffic.rate === null ? '—' : formatRate(traffic.rate)} foot={rateFoot} />
      </section>

      <div className="overview-main">
        <section className="panel traffic-panel">
          <div className="panel-head">
            <h2>Live traffic</h2>
            <span className={`badge traffic-feed-badge is-${traffic.status}`} role="status" aria-label="Live traffic status">
              {feedLabel}
            </span>
          </div>
          <TrafficChart traffic={traffic} formatRate={formatRate} />
        </section>

        <div className="overview-side">
          {settings && (
            <section className="panel hub-summary">
              <div className="panel-head">
                <h2>Network</h2>
                <button
                  type="button"
                  className="text-action"
                  aria-label="Network settings"
                  onClick={() => setPage('settings')}
                >
                  Settings <ArrowUpRight size={13} />
                </button>
              </div>
              <dl className="hub-specs">
                <div>
                  <dt>Subnet</dt>
                  <dd className="mono">{settings.subnet}</dd>
                </div>
                <div>
                  <dt>Hub</dt>
                  <dd className="mono">{hubAddressFromSubnet(settings.subnet)}</dd>
                </div>
                <div className="hub-spec-wide">
                  <dt>Endpoint</dt>
                  <dd className="mono" title={settings.endpoint}>
                    {settings.endpoint}
                  </dd>
                </div>
                <div className="hub-spec-wide">
                  <dt>Policy</dt>
                  <dd className="hub-policy-val">
                    <Shield size={12} />
                    <span>Default deny</span>
                  </dd>
                </div>
              </dl>
            </section>
          )}

          <section className="panel recent-panel">
            <div className="panel-head">
              <h2>Peers</h2>
              <button type="button" className="text-action" onClick={() => setPage('peers')}>
                Manage <ArrowUpRight size={13} />
              </button>
            </div>
            {sortedPeers.length ? (
              <div className="mini-peer-list">
                {sortedPeers.map(peer => {
                  const online = isPeerOnline(peer)
                  return (
                    <div className="mini-peer" key={peer.id}>
                      <span className={`connection-dot${peer.enabled === false ? ' is-paused' : online ? ' is-online' : ''}`} />
                      <div className="mini-peer-main">
                        <b title={peer.name}>{peer.name}</b>
                        <small className="mono">{peer.ipv4}</small>
                      </div>
                      <span className="mini-status">{peer.enabled === false ? 'Disabled' : timeAgo(peer.last_handshake_unix)}</span>
                      <PeerTraffic peer={peer} compact />
                    </div>
                  )
                })}
              </div>
            ) : (
              <div className="empty-state compact-empty">
                <b>No peers yet</b>
                <button type="button" className="text-action" onClick={() => setPage('peers')}>
                  Add a peer <Plus size={13} />
                </button>
              </div>
            )}
          </section>
        </div>
      </div>
    </div>
  )
}

function Metric({ icon, label, value, foot }: { icon: ReactNode; label: string; value: string; foot: string }) {
  return (
    <div className="metric-card">
      <div className="metric-label">
        <span>{label}</span>
        {icon}
      </div>
      <div className="metric-value mono">{value}</div>
      <div className="metric-foot">{foot}</div>
    </div>
  )
}
