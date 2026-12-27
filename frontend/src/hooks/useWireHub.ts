import { useCallback, useEffect, useRef, useState } from 'react'
import { api, ApiError, mutationFailure, rememberToken } from '../api/client'
import { usePolling } from '../usePolling'
import { TRAFFIC_INTERVAL_MS, useTraffic } from '../useTraffic'
import {
  appendResource,
  confirmDiscardConfig,
  type Configuration,
  type Forward,
  type Group,
  type ModalState,
  type NetworkSettings,
  type NewForward,
  type Page,
  type Peer,
  type Provision,
  type RuntimeStatus,
  type SetupRequest,
  type SetupStatus,
  type UpdatePeer,
} from '../types'

type PolicyState = { dirty: boolean; saving: boolean; uncertain: boolean; error: string; conflict: Configuration | null }
type SettingsState = { saving: boolean; error: string; version: number }

const INITIAL_POLICY: PolicyState = { dirty: false, saving: false, uncertain: false, error: '', conflict: null }
const INITIAL_SETTINGS: SettingsState = { saving: false, error: '', version: 0 }
const KNOWN_PEER_CONFLICT =
  /^(address pool exhausted|peer conflict|peer name already exists\.?|name already exists\.?|setup required)$/i

const policySnapshotKey = (items: Group[]) =>
  JSON.stringify(items.map(g => [g.id, [...(g.allowed_groups ?? [])].sort()]).sort((a, b) => String(a[0]).localeCompare(String(b[0]))))

const sameIdSet = (a: readonly string[], b: readonly string[]) => {
  const sa = new Set(a), sb = new Set(b)
  return sa.size === sb.size && [...sa].every(id => sb.has(id))
}

export function useWireHub() {
  const [connected, setConnected] = useState(false)
  const [page, setPage] = useState<Page>('overview')
  const [setup, setSetup] = useState<SetupStatus | null>(null)
  const [peers, setPeers] = useState<Peer[]>([])
  const [groups, setGroups] = useState<Group[]>([])
  const [forwards, setForwards] = useState<Forward[]>([])
  const [runtime, setRuntime] = useState<RuntimeStatus | null>(null)
  const [runtimeError, setRuntimeError] = useState('')
  const [sampledAt, setSampledAt] = useState<Date | null>(null)

  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [toast, setToast] = useState('')
  const [modal, setModal] = useState<ModalState | null>(null)
  const [provision, setProvision] = useState<{ data: Provision; retained: boolean } | null>(null)

  const [pendingPeers, setPendingPeers] = useState<Set<string>>(() => new Set())
  const pendingPeersRef = useRef(new Set<string>())
  const [settingsState, setSettingsState] = useState<SettingsState>(INITIAL_SETTINGS)
  const settingsSavingRef = useRef(false)

  const [policy, setPolicyState] = useState<PolicyState>(INITIAL_POLICY)
  const policyRef = useRef(INITIAL_POLICY)
  const setPolicy = useCallback((patch: Partial<PolicyState>) => {
    const next = { ...policyRef.current, ...patch }
    policyRef.current = next
    setPolicyState(next)
  }, [])
  const setPolicyDirty = useCallback((dirty: boolean) => setPolicy({ dirty }), [setPolicy])

  const configRevisionRef = useRef<number | null>(null)
  const revisionNeedsRefreshRef = useRef(false)
  const sessionRef = useRef(0)
  const mutationEpochRef = useRef(0)
  const loadRef = useRef(0)

  const { traffic, sample: sampleTraffic, interrupt: interruptTraffic, reset: resetTraffic } = useTraffic()

  const invalidateLoads = useCallback(() => { ++mutationEpochRef.current }, [])
  const configurationChanged = () => { ++mutationEpochRef.current; revisionNeedsRefreshRef.current = true }

  const runMutation = async <T,>(task: () => Promise<T>, onSuccess: (result: T) => void, onError?: (err: unknown) => void) => {
    const session = sessionRef.current
    invalidateLoads()
    try {
      const result = await task()
      if (session !== sessionRef.current) return false
      configurationChanged()
      onSuccess(result)
      return true
    } catch (e) {
      if (session !== sessionRef.current) return false
      if (onError) onError(e)
      else throw e
      return false
    } finally {
      if (session === sessionRef.current) configurationChanged()
    }
  }

  const withPeerLock = async (id: string, fn: () => Promise<boolean>) => {
    if (pendingPeersRef.current.has(id)) return false
    const session = sessionRef.current
    pendingPeersRef.current.add(id)
    setPendingPeers(new Set(pendingPeersRef.current))
    try {
      return await fn()
    } finally {
      if (session === sessionRef.current) {
        pendingPeersRef.current.delete(id)
        setPendingPeers(new Set(pendingPeersRef.current))
      }
    }
  }

  const navigate = useCallback(
    (next: Page) => {
      if (next !== page && policyRef.current.dirty && !confirm('Discard unsaved policy changes?')) return
      setPage(next)
    },
    [page],
  )

  const load = useCallback(async () => {
    if (!connected || !setup?.configured) return
    const session = sessionRef.current
    invalidateLoads()
    const epoch = mutationEpochRef.current
    const request = ++loadRef.current
    const isCurrent = () => session === sessionRef.current && epoch === mutationEpochRef.current && request === loadRef.current

    setBusy(true)
    setError('')
    try {
      const settingsPending = settingsSavingRef.current
      const policyPending = policyRef.current.saving
      const [peerList, config, status] = await Promise.all([api.peers(), api.config(), api.setup()])
      if (!isCurrent()) return
      setPeers(peerList)
      if (!policyPending && !policyRef.current.saving && !policyRef.current.dirty) {
        setGroups(config.groups)
        configRevisionRef.current = config.revision
        revisionNeedsRefreshRef.current = false
      }
      if (!settingsPending && !settingsSavingRef.current) {
        setSetup(status)
        setSettingsState(prev => (prev.error ? { ...prev, error: '' } : prev))
      }
      setForwards(config.forwards)
    } catch (e) {
      if (isCurrent()) setError(e instanceof Error ? e.message : 'Connection failed. Check the server.')
    } finally {
      if (session === sessionRef.current && request === loadRef.current) setBusy(false)
    }
  }, [connected, setup?.configured, invalidateLoads])

  useEffect(() => { void load() }, [load])

  const guardUnload = policy.dirty || (provision !== null && !provision.retained)
  useEffect(() => {
    if (!guardUnload) return
    const guard = (e: BeforeUnloadEvent) => { e.preventDefault(); e.returnValue = '' }
    window.addEventListener('beforeunload', guard)
    return () => window.removeEventListener('beforeunload', guard)
  }, [guardUnload])

  useEffect(() => {
    if (!toast) return
    const id = window.setTimeout(() => setToast(''), 2800)
    return () => window.clearTimeout(id)
  }, [toast])

  usePolling({
    enabled: connected && !!setup?.configured,
    interval: TRAFFIC_INTERVAL_MS,
    poll: async signal => {
      const session = sessionRef.current
      const data = await api.peers(signal)
      if (signal.aborted || session !== sessionRef.current) return
      const fresh = new Map(data.map(peer => [peer.id, peer]))
      setPeers(prev =>
        prev.map(peer => {
          const stats = fresh.get(peer.id)
          return stats
            ? { ...peer, received_bytes: stats.received_bytes, sent_bytes: stats.sent_bytes, last_handshake_unix: stats.last_handshake_unix }
            : peer
        }),
      )
      sampleTraffic(data)
      setSampledAt(new Date())
    },
    onError: () => interruptTraffic('reconnecting'),
    onPause: () => interruptTraffic('paused', true),
    onResume: () => interruptTraffic('connecting', true),
  })

  usePolling({
    enabled: connected && !!setup?.configured,
    interval: 5000,
    maxRetryDelay: 10_000,
    poll: async signal => {
      const session = sessionRef.current
      const status = await api.status(signal)
      if (signal.aborted || session !== sessionRef.current) return
      setRuntime(status)
      setRuntimeError('')
    },
    onError: err => setRuntimeError(err instanceof Error ? err.message : 'Runtime status unavailable.'),
  })

  const reloadPolicy = async (adopt = true) => {
    const session = sessionRef.current
    invalidateLoads()
    const epoch = mutationEpochRef.current
    const [config, status] = await Promise.all([api.config(), api.status()])
    if (session !== sessionRef.current) throw new Error('Session ended.')
    if (epoch !== mutationEpochRef.current) throw new Error('Policy changed while reloading. Reload again.')
    setRuntime(status)
    setRuntimeError('')
    if (!status.ready || status.applied_revision == null || status.applied_revision < config.revision) {
      throw new Error('Configuration is saved; runtime activation is pending.')
    }
    if (adopt) {
      setGroups(config.groups)
      configRevisionRef.current = config.revision
      revisionNeedsRefreshRef.current = false
    }
    return config
  }

  const recoverPolicy = async () => {
    if (policyRef.current.saving) throw new Error('Policy save in progress.')
    const session = sessionRef.current
    setPolicy({ saving: true })
    try {
      await reloadPolicy()
      setPolicy({ uncertain: false, error: '', conflict: null })
    } catch (e) {
      if (session === sessionRef.current) setPolicy({ error: e instanceof Error ? e.message : 'Unable to reload policy.' })
      throw e
    } finally {
      if (session === sessionRef.current) setPolicy({ saving: false })
    }
  }

  const savePolicy = async (changes: { id: string; allowed: string[] }[]) => {
    const cur = policyRef.current
    if (cur.saving || cur.uncertain || cur.conflict || configRevisionRef.current === null) {
      throw new Error('Review server policy before saving.')
    }
    const session = sessionRef.current
    let expected = configRevisionRef.current
    const isCurrent = () => session === sessionRef.current

    setPolicy({ saving: true, error: '' })
    invalidateLoads()
    try {
      if (revisionNeedsRefreshRef.current) {
        const latest = await api.config()
        if (!isCurrent()) return
        if (policySnapshotKey(latest.groups) !== policySnapshotKey(groups)) throw new ApiError('Configuration changed', 409)
        expected = latest.revision
        configRevisionRef.current = expected
        revisionNeedsRefreshRef.current = false
      }
      const result = await api.savePolicy(expected, changes)
      if (!isCurrent()) return
      configRevisionRef.current = result.revision
      setGroups(result.groups)
      setToast('Policy saved')
    } catch (e) {
      if (!isCurrent()) return
      invalidateLoads()
      if (e instanceof ApiError && e.status === 409) {
        try {
          const config = await api.config()
          if (isCurrent()) setPolicy({ conflict: config, error: 'Configuration changed elsewhere. Review server changes before saving.' })
        } catch {
          if (isCurrent()) setPolicy({ uncertain: true, error: 'Conflict detected. Reload server policy to continue.' })
        }
        throw e
      }
      setPolicy({ uncertain: true })
      try {
        const config = await reloadPolicy(false)
        if (!isCurrent()) return
        const matches = changes.every(change => {
          const group = config.groups.find(g => g.id === change.id)
          return group && sameIdSet(group.allowed_groups ?? [], change.allowed)
        })
        if (matches) {
          setGroups(config.groups)
          configRevisionRef.current = config.revision
          setPolicy({ uncertain: false, error: 'Response unconfirmed; active server policy matches your changes.' })
          return
        }
        setPolicy({
          uncertain: false,
          conflict: config.revision !== expected ? config : null,
          error: 'Save failed. Server policy reloaded; your draft is retained for review.',
        })
      } catch {
        if (isCurrent()) setPolicy({ error: 'Save unconfirmed. Reload server policy to continue.' })
      }
      throw e
    } finally {
      if (isCurrent()) {
        invalidateLoads()
        setPolicy({ saving: false })
      }
    }
  }

  const resolveConflict = () => {
    const conflict = policyRef.current.conflict
    if (!conflict) return
    setGroups(conflict.groups)
    configRevisionRef.current = conflict.revision
    revisionNeedsRefreshRef.current = false
    setPolicy({ conflict: null, error: 'Review the resulting policy, then Save to apply.' })
  }

  const login = async (rawToken: string) => {
    const candidate = rawToken.trim()
    if (!candidate) return
    const session = ++sessionRef.current
    rememberToken(candidate)
    try {
      const setupStatus = await api.setup()
      if (session !== sessionRef.current) return
      setSetup(setupStatus)
      setConnected(true)
    } catch (err) {
      if (session !== sessionRef.current) return
      rememberToken('')
      throw new Error(err instanceof Error ? err.message : 'Connection failed. Check the server and token.')
    }
  }

  const setupNetwork = async (body: SetupRequest) => {
    const session = sessionRef.current
    try {
      const settings = await api.createSetup(body)
      if (session !== sessionRef.current) return
      setSetup({ configured: true, settings })
      setPage('overview')
    } catch (e) {
      if (session !== sessionRef.current) return
      if (e instanceof ApiError && e.status === 409) {
        try {
          const status = await api.setup()
          if (session === sessionRef.current && status.configured && status.settings) {
            setSetup(status)
            setPage('overview')
            return
          }
        } catch { /* Preserve conflict below. */ }
        throw new Error('Setup is already in progress. Refresh to check the network.')
      }
      throw new Error(e instanceof ApiError ? e.message : mutationFailure(e, 'Unable to save settings.'))
    }
  }

  const signOut = () => {
    if (policyRef.current.dirty && !confirm('Sign out and discard unsaved policy changes?')) return
    if (provision && !provision.retained && !confirmDiscardConfig()) return
    resetTraffic()
    ++sessionRef.current
    rememberToken('')
    configRevisionRef.current = null
    revisionNeedsRefreshRef.current = false
    settingsSavingRef.current = false
    pendingPeersRef.current.clear()
    setPolicy(INITIAL_POLICY)
    setSettingsState(INITIAL_SETTINGS)
    setPendingPeers(new Set())
    setConnected(false); setRuntime(null); setRuntimeError(''); setSampledAt(null)
    setPeers([]); setGroups([]); setForwards([]); setSetup(null)
    setModal(null); setProvision(null); setError(''); setToast(''); setBusy(false); setPage('overview')
  }

  const createPeer = async (name: string, groupId: string) => {
    await runMutation(
      () => api.createPeer(name, groupId),
      created => {
        setModal(null)
        setProvision({ data: created, retained: false })
        setPeers(v => appendResource(v, created.peer))
      },
      e => {
        if (e instanceof ApiError) {
          if (KNOWN_PEER_CONFLICT.test(e.message)) throw new Error(e.message)
          if (e.status === 409) throw new Error('Unable to create peer. Refresh peers and check network settings before retrying.')
        }
        throw new Error(mutationFailure(e, 'Creation unconfirmed. Refresh peers before retrying.'))
      },
    )
  }

  const createGroup = async (name: string) => {
    await runMutation(
      () => api.createGroup(name),
      created => {
        setGroups(v => appendResource(v, created))
        setModal(null)
        setToast('Group created')
      },
      e => {
        if (e instanceof ApiError && e.status === 409) throw new Error('Group name already exists.')
        throw new Error(mutationFailure(e, 'Creation unconfirmed. Refresh groups before retrying.'))
      },
    )
  }

  const updatePeer = (peer: Peer, changes: UpdatePeer) =>
    withPeerLock(peer.id, () => {
      setError('')
      return runMutation(
        () => api.updatePeer(peer.id, changes),
        data => {
          setPeers(items =>
            items.map(item => (item.id === peer.id ? { ...item, name: data.name, enabled: data.enabled, group_id: data.group_id } : item)),
          )
          setToast(
            changes.group_id !== undefined ? 'Group updated'
              : changes.name !== undefined ? 'Peer renamed'
                : data.enabled ? 'Peer enabled' : 'Peer disabled',
          )
        },
        e => { throw new Error(mutationFailure(e, 'Update unconfirmed. Refresh peers before retrying.')) },
      )
    })

  const changePeer = async (peer: Peer, changes: UpdatePeer) => {
    try { await updatePeer(peer, changes) }
    catch (e) { setError(e instanceof Error ? e.message : 'Unable to update peer.') }
  }

  const deletePeer = async (peer: Peer) => {
    if (pendingPeersRef.current.has(peer.id)) return
    if (!confirm(`Remove peer "${peer.name}"? Its configuration will stop working.`)) return
    await withPeerLock(peer.id, () => {
      setError('')
      return runMutation(
        () => api.deletePeer(peer.id),
        () => {
          setPeers(v => v.filter(x => x.id !== peer.id))
          setForwards(v => v.filter(x => x.target_peer_id !== peer.id))
          setToast('Peer removed')
        },
        e => setError(mutationFailure(e, 'Deletion unconfirmed. Refresh to check the current state.')),
      )
    })
  }

  const deleteGroup = async (group: Group) => {
    if (policyRef.current.saving || policyRef.current.uncertain) return
    if (!confirm(`Delete group "${group.name}"?`)) return
    await runMutation(
      () => api.deleteGroup(group.id),
      () => {
        setGroups(v => v.filter(x => x.id !== group.id).map(x => ({ ...x, allowed_groups: (x.allowed_groups ?? []).filter(id => id !== group.id) })))
        setForwards(v => v.map(f => ({ ...f, allowed_group_ids: f.allowed_group_ids.filter(id => id !== group.id) })))
        setToast('Group deleted')
      },
      e => setError(mutationFailure(e, 'Deletion unconfirmed. Refresh before retrying.')),
    )
  }

  const loadForward = useCallback(async (id: string) => {
    const session = sessionRef.current
    try {
      const config = await api.config()
      if (session !== sessionRef.current) return null
      const forward = config.forwards.find(item => item.id === id)
      if (!forward) throw new Error('Forward no longer exists. Close this dialog and refresh.')
      return { forward, revision: config.revision }
    } catch (cause) {
      if (session !== sessionRef.current) return null
      throw new Error(mutationFailure(cause, 'Unable to load forward. Close and reopen to retry.'))
    }
  }, [])

  const saveForward = async (
    body: NewForward,
    edit?: { id: string; revision: number },
  ): Promise<{ ok: true } | { ok: false; error: string; reload: boolean }> => {
    let failure: { ok: false; error: string; reload: boolean } | null = null
    await runMutation(
      () => (edit ? api.updateForward(edit.id, edit.revision, body) : api.createForward(body)),
      saved => {
        setForwards(prev => (edit ? prev.map(item => (item.id === saved.id ? saved : item)) : appendResource(prev, saved)))
        setModal(null)
        setToast(edit ? 'Forward updated' : 'Forward created')
      },
      cause => {
        const reload =
          !!edit &&
          (!(cause instanceof ApiError) ||
            cause.code === 'revision_conflict' ||
            cause.status === 503 ||
            cause.status === 404)
        failure = { ok: false, error: mutationFailure(cause, 'Result unconfirmed. Refresh before retrying.'), reload }
      },
    )
    return failure ?? { ok: true }
  }

  const deleteForward = async (forward: Forward) => {
    if (!confirm(`Delete forward "${forward.name}"?`)) return
    await runMutation(
      () => api.deleteForward(forward.id),
      () => {
        setForwards(v => v.filter(x => x.id !== forward.id))
        setToast('Forward deleted')
      },
      e => setError(mutationFailure(e, 'Deletion unconfirmed. Refresh before retrying.')),
    )
  }

  const saveSettings = async (defaults: Pick<NetworkSettings, 'endpoint' | 'persistent_keepalive'>) => {
    if (settingsSavingRef.current) return
    const session = sessionRef.current
    settingsSavingRef.current = true
    setSettingsState(prev => ({ ...prev, saving: true, error: '' }))
    try {
      await runMutation(
        () => api.updateSettings(defaults),
        settings => {
          setSetup({ configured: true, settings })
          setSettingsState(prev => ({ ...prev, version: prev.version + 1 }))
          setToast('Settings saved')
        },
        e => setSettingsState(prev => ({ ...prev, error: mutationFailure(e, 'Unable to save settings.') })),
      )
    } finally {
      if (session === sessionRef.current) {
        settingsSavingRef.current = false
        setSettingsState(prev => ({ ...prev, saving: false }))
      }
    }
  }

  const markProvisionRetained = (target: Provision) => setProvision(cur => (cur?.data === target ? { ...cur, retained: true } : cur))
  const closeProvision = (target: Provision) => setProvision(cur => (cur?.data === target ? null : cur))

  return {
    connected, login, setupNetwork, signOut, setup, page, navigate,
    peers, groups, forwards, runtime, runtimeError, sampledAt, traffic,
    busy, error, toast, setToast, load, modal, setModal,
    provision, markProvisionRetained, closeProvision, pendingPeers,
    createPeer, createGroup, updatePeer,
    togglePeer: (peer: Peer) => changePeer(peer, { enabled: !peer.enabled }),
    movePeer: (peer: Peer, group_id: string) => changePeer(peer, { group_id }),
    deletePeer, deleteGroup, loadForward, saveForward, deleteForward,
    policy, setPolicyDirty, savePolicy, recoverPolicy, resolveConflict,
    settingsState, saveSettings,
  }
}
