import { Component, useEffect, useRef, useState, type ReactNode } from 'react'
import { Check, Copy, Download, KeyRound, QrCode } from 'lucide-react'
import { QRCodeSVG } from 'qrcode.react'
import { copyText } from '../../clipboard'
import Dialog from '../Dialog'
import { confirmDiscardConfig, type Provision } from '../../types'

// Large configurations can exceed QR capacity. Keep file/copy import available.
class QRBoundary extends Component<{ children: ReactNode }, { failed: boolean }> {
  state = { failed: false }
  static getDerivedStateFromError() {
    return { failed: true }
  }
  render() {
    return this.state.failed ? (
      <div className="qr-fallback" role="status">
        <QrCode size={28} />
        <p>This configuration is too large for a QR code. Download or copy it to import instead.</p>
      </div>
    ) : (
      this.props.children
    )
  }
}

type Props = {
  data: Provision
  group: string
  retained: boolean
  onRetained: () => void
  onClose: () => void
}

export default function ProvisionDialog({ data, group, retained, onRetained, onClose }: Props) {
  const [copied, setCopied] = useState(false)
  const [downloadStarted, setDownloadStarted] = useState(false)
  const [error, setError] = useState('')
  const mountedRef = useRef(true)

  useEffect(() => () => {
    mountedRef.current = false
  }, [])

  const close = () => {
    if (retained || confirmDiscardConfig()) onClose()
  }

  const download = () => {
    const a = document.createElement('a')
    const url = URL.createObjectURL(new Blob([data.config], { type: 'text/plain' }))
    a.href = url
    a.download = `${data.peer.name.replace(/[^a-z0-9-_]/gi, '-')}.conf`
    a.click()
    setDownloadStarted(true)
    onRetained()
    window.setTimeout(() => URL.revokeObjectURL(url), 1000)
  }

  const copy = async () => {
    const ok = await copyText(data.config)
    if (!mountedRef.current) return
    if (ok) {
      setCopied(true)
      onRetained()
      setError('')
    } else {
      setError('Copy failed. Download the configuration instead.')
    }
  }

  return (
    <Dialog title="Peer ready" onClose={close} className="provision-dialog">
      <div className="peer-dialog-intro">
        <span className="peer-dialog-symbol is-ready">
          <Check size={18} />
        </span>
        <div>
          <h3>Your configuration is ready</h3>
          <p>Import it into WireGuard to connect your device.</p>
        </div>
      </div>

      <div className="provision-layout">
        <div className="provision-main">
          <dl className="provision-details">
            <dt>Peer</dt>
            <dd>{data.peer.name}</dd>
            <dt>Address</dt>
            <dd className="mono">{data.peer.ipv4}/32</dd>
            <dt>Group</dt>
            <dd>{group}</dd>
          </dl>

          <div className="secret-warning">
            <KeyRound size={15} />
            <div>
              <b>Keep your configuration safe.</b>
              <span>The private key and QR code are shown only now and cannot be recovered.</span>
            </div>
          </div>

          <div className="provision-actions">
            <button type="button" className="button button-quiet" onClick={() => void copy()}>
              {copied ? <Check size={15} /> : <Copy size={15} />}
              {copied ? 'Copied' : 'Copy'}
            </button>
            <button type="button" className="button button-primary" onClick={download}>
              <Download size={15} />
              Download
            </button>
          </div>

          {downloadStarted && (
            <p className="field-note" role="status">
              Download started. Check that the configuration file was saved before closing.
            </p>
          )}
          {error && (
            <div className="form-error" role="alert">
              {error}
            </div>
          )}
        </div>

        <section className="provision-scan" aria-labelledby="scan-title">
          <h3 id="scan-title">
            <QrCode size={15} />
            Scan to connect
          </h3>
          <div className="provision-qr">
            <QRBoundary key={data.config}>
              <QRCodeSVG value={data.config} size={240} level="M" marginSize={4} role="img" aria-label="WireGuard configuration QR code" />
            </QRBoundary>
          </div>
          <p>
            In the WireGuard app, tap <b>+</b> and choose <b>Create from QR code</b>.
          </p>
        </section>
      </div>

      <details className="config-details">
        <summary>WireGuard configuration</summary>
        <pre>{data.config}</pre>
      </details>

      <div className="provision-footer">
        <p>Saved the file or imported the QR code? You can close this dialog.</p>
        <button
          type="button"
          className="button button-quiet"
          onClick={() => {
            onRetained()
            onClose()
          }}
        >
          <Check size={15} />
          Done
        </button>
      </div>
    </Dialog>
  )
}
