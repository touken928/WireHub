import { ArrowRight, Network, Pencil, Plus, Shield, Trash2 } from 'lucide-react'
import { groupName, hubAddressFromSubnet, parseForwardAccess, type Forward, type Group, type Peer } from '../types'

type Props = {
  forwards: Forward[]
  subnet: string
  peers: Peer[]
  groups: Group[]
  loadError: string
  onRetry: () => void
  onCreate: () => void
  onEdit: (forward: Forward) => void
  onDelete: (forward: Forward) => void
}

export default function ForwardsPage({
  forwards,
  subnet,
  peers,
  groups,
  loadError,
  onRetry,
  onCreate,
  onEdit,
  onDelete,
}: Props) {
  const hubAddress = hubAddressFromSubnet(subnet)

  return (
    <div className="page-view table-view">
      {loadError ? (
        <div className="error-banner" role="alert">
          <span>{loadError}</span>
          <button type="button" onClick={onRetry}>
            Retry
          </button>
        </div>
      ) : (
        <section className="panel table-panel">
          {forwards.length ? (
            <>
              <div className="forward-list-head" aria-hidden="true">
                <span>Service</span>
                <span>Route</span>
                <span>Allowed groups</span>
                <span>Actions</span>
              </div>
              <div className="table-scroll forward-list">
                {forwards.map(forward => {
                  const target = peers.find(peer => peer.id === forward.target_peer_id)
                  const access = parseForwardAccess(forward.allowed_group_ids)
                  return (
                    <article className="forward-card" key={forward.id}>
                      <div className="forward-identity">
                        <div className="forward-title-row">
                          <h3 title={forward.name}>{forward.name}</h3>
                          <span className="badge mono">{forward.protocol.toUpperCase()}</span>
                        </div>
                      </div>

                      <div className="route-visual">
                        <div>
                          <small>Hub entry</small>
                          <b className="mono">
                            <span>{hubAddress}</span>
                            <wbr />
                            <span>:{forward.listen_port}</span>
                          </b>
                        </div>
                        <ArrowRight className="route-arrow" size={15} />
                        <div>
                          <small title={target?.name}>{target?.name ?? 'Peer removed'}</small>
                          <b className="mono">
                            <span>{target?.ipv4 ?? '—'}</span>
                            <wbr />
                            <span>:{forward.target_port}</span>
                          </b>
                        </div>
                      </div>

                      <div className="forward-access">
                        <Shield size={14} />
                        <div className="allow-chips">
                          {access.kind === 'all' ? (
                            <span className="all-peers-chip">All peers</span>
                          ) : access.groupIds.length ? (
                            access.groupIds.map(id => (
                              <span key={id} title={groupName(groups, id)}>
                                {groupName(groups, id)}
                              </span>
                            ))
                          ) : (
                            <span className="denied-label">No access</span>
                          )}
                        </div>
                      </div>

                      <div className="forward-card-actions">
                        <button
                          type="button"
                          className="icon-button"
                          aria-label={`Edit forward ${forward.name}`}
                          title="Edit forward"
                          onClick={() => onEdit(forward)}
                        >
                          <Pencil size={15} />
                        </button>
                        <button
                          type="button"
                          className="icon-button danger-on-hover"
                          aria-label={`Delete forward ${forward.name}`}
                          title="Delete forward"
                          onClick={() => onDelete(forward)}
                        >
                          <Trash2 size={15} />
                        </button>
                      </div>
                    </article>
                  )
                })}
              </div>
            </>
          ) : (
            <div className="empty-panel">
              <div className="empty-state">
                <div className="empty-mark">
                  <Network size={22} />
                </div>
                <b>No forwards yet</b>
                <button type="button" className="button button-primary" onClick={onCreate}>
                  <Plus size={15} />
                  New forward
                </button>
              </div>
            </div>
          )}
        </section>
      )}
    </div>
  )
}
