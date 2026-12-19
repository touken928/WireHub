import { ArrowDownLeft, ArrowUpRight } from 'lucide-react'
import { formatBytes, type Peer } from '../../types'

type Counters = Pick<Peer, 'received_bytes' | 'sent_bytes'>
export { formatBytes }

export default function PeerTraffic({ peer, compact = false }: { peer: Counters; compact?: boolean }) {
  // API counters use the hub's perspective: received from / sent to this peer.
  const upload = formatBytes(peer.received_bytes)
  const download = formatBytes(peer.sent_bytes)

  if (compact) {
    return (
      <span className="mini-traffic mono">
        <span title="Upload from this peer" aria-label={`Upload: ${upload}`}>
          ↑ {upload}
        </span>
        <i aria-hidden="true">/</i>
        <span title="Download to this peer" aria-label={`Download: ${download}`}>
          ↓ {download}
        </span>
      </span>
    )
  }

  return (
    <div className="peer-traffic">
      <div title="Upload from this peer">
        <span>
          <ArrowUpRight size={12} />
          Upload
        </span>
        <b className="mono">{upload}</b>
      </div>
      <div title="Download to this peer">
        <span>
          <ArrowDownLeft size={12} />
          Download
        </span>
        <b className="mono">{download}</b>
      </div>
    </div>
  )
}
