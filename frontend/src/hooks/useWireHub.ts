import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  ApiError,
  client,
  configApi,
  forwardsApi,
  mutationFailure,
  rememberToken,
  setupApi,
} from '../api/client'
import { TRAFFIC_INTERVAL_MS, useTraffic } from '../useTraffic'
import { usePolling } from '../usePolling'
import {
  appendResource,
  confirmDiscardConfig,
  isPeerOnline,
  type Configuration,
  type Forward,
  type Group,
  type ModalState,
  type NetworkSettings,
  type Page,
  type Peer,
  type Provision,
  type RuntimeStatus,
  type SetupStatus,
  type UpdatePeer,
} from '../types'

export function useWireHub() {
  const [token, setToken] = useState('')
  const [connected, setConnected] = useState(false)
  const [page, setPage] = useState<Page>('overview')
  const [mobileNav, setMobileNav] = useState(false)

  const [setup, setSetup] = useState<SetupStatus | null>(null)
  const [peers, setPeers] = useState<Peer[]>([])
  const [groups, setGroups] = useState<Group[]>([])
  const [forwards, setForwards] = useState<Forward[]>([])
  const [runtime, setRuntime] = useState<RuntimeStatus | null>(null)
  const [runtimeError, setRuntimeError] = useState('')
  const [sampledAt, setSampledAt] = useState<Date | null>(null)

  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [forwardsError, setForwardsError] = useState('')
  const [toast, setToast] = useState('')

  const [loginError, setLoginError] = useState('')
  const [loginBusy, setLoginBusy] = useState(false)

  const [modal, setModal] = useState<ModalState | null>(null)
  const [provision, setProvision] = useState<Provision | null>(null)
  const [provisionRetained, setProvisionRetained] = useState(false)
  const provisionGenerationRef = useRef(0)

  const [pendingPeers, setPendingPeers] = useState<Set<string>>(() => new Set())
  const pendingPeersRef = useRef(new Set<string>())

  const [settingsSaving, setSettingsSaving] = useState(false)
  const [settingsError, setSettingsError] = useState('')
  const [settingsVersion, setSettingsVersion] = useState(0)
  const settingsPendingRef = useRef(false)

  const [policyDirty, updatePolicyDirty] = useState(false)
  const policyDirtyRef = useRef(false)
  const setPolicyDirty = useCallback((value: boolean) => {
    policyDirtyRef.current = value
    updatePolicyDirty(value)
  }, [])

  const [policySaving, setPolicySaving] = useState(false)
  const [policyUncertain, setPolicyUncertain] = useState(false)
  const [policyError, setPolicyError] = useState('')
  const [policyConflict, setPolicyConflict] = useState<Configuration | null>(null)
  const policyPendingRef = useRef(false)
  const policyUncertainRef = useRef(false)
  const policyVersionRef = useRef(0)

  const configRevisionRef = useRef<number | null>(null)
  const revisionNeedsRefreshRef = useRef(false)
  const sessionRef = useRef(0)
  const mutationEpochRef = useRef(0)
  const loadRef = useRef(0)

  const { traffic, sample: sampleTraffic, interrupt: interruptTraffic, reset: resetTraffic } = useTraffic()

  const isSessionCurrent = useCallback((session: number) => session === sessionRef.current, [])
  const invalidateLoads = useCallback(() => {
    ++mutationEpochRef.current
  }, [])
  const configurationChanged = useCallback(() => {
    ++mutationEpochRef.current
    revisionNeedsRefreshRef.current = true
  }, [])

  const beginPeerMutation = (id: string) => {
    if (pendingPeersRef.current.has(id)) return false
    pendingPeersRef.current.add(id)
    setPendingPeers(new Set(pendingPeersRef.current))
    return true
  }

  const finishPeerMutation = (id: string) => {
    pendingPeersRef.current.delete(id)
    setPendingPeers(new Set(pendingPeersRef.current))
  }

  const navigate = useCallback(
    (next: Page) => {
      if (next !== page && policyDirtyRef.current && !confirm('Discard unsaved policy changes?')) return
      setPage(next)
      setMobileNav(false)
    },
    [page],
  )

  const load = useCallback(async () => {
    if (!connected || !setup?.configured) return
    const session = sessionRef.current
    invalidateLoads()
    const epoch = mutationEpochRef.current
    const request = ++loadRef.current
    const isCurrent = () =>
      session === sessionRef.current && epoch === mutationEpochRef.current && request === loadRef.current

    setBusy(true)
    setError('')
    try {
      const settingsPending = settingsPendingRef.current
      const policyPending = policyPendingRef.current
      const [p, config, status] = await Promise.all([
        client.GET('/api/peers'),
        configApi.get(),
        setupApi.get(),
      ])
      if (!isCurrent()) return
      if (p.error) throw new Error('Unable to load data. Check your access token.')
      setPeers(p.data ?? [])
      if (!policyPending && !policyPendingRef.current && !policyDirtyRef.current) {
        setGroups(config.groups)
        configRevisionRef.current = config.revision
        revisionNeedsRefreshRef.current = false
      }
      if (!settingsPending && !settingsPendingRef.current) {
        setSetup(status)
        setSettingsError('')
      }
      try {
        const list = await forwardsApi.list()
        if (isCurrent()) {
          setForwards(list)
          setForwardsError('')
        }
      } catch (e) {
        if (isCurrent()) setForwardsError(e instanceof Error ? e.message : 'Unable to load forwards.')
      }
    } catch (e) {
      if (isCurrent()) setError(e instanceof Error ? e.message : 'Connection failed. Check the server.')
    } finally {
      if (session === sessionRef.current && request === loadRef.current) setBusy(false)
    }
  }, [connected, setup?.configured, invalidateLoads])

  useEffect(() => {
    void load()
  }, [load])

  useEffect(() => {
    if (!policyDirty) return
    const guard = (e: BeforeUnloadEvent) => {
      e.preventDefault()
      e.returnValue = ''
    }
    window.addEventListener('beforeunload', guard)
    return () => window.removeEventListener('beforeunload', guard)
  }, [policyDirty])

  useEffect(() => {
    if (!provision || provisionRetained) return
    const guard = (e: BeforeUnloadEvent) => {
      e.preventDefault()
      e.returnValue = ''
    }
    window.addEventListener('beforeunload', guard)
    return () => window.removeEventListener('beforeunload', guard)
  }, [provision, provisionRetained])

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
      const { data, error: err } = await client.GET('/api/peers', { cache: 'no-store', signal })
      if (signal.aborted || session !== sessionRef.current) return
      if (err || !data) throw new Error('Unable to refresh peer statistics.')
      const fresh = new Map(data.map(peer => [peer.id, peer]))
      setPeers(previous =>
        previous.map(peer => {
          const stats = fresh.get(peer.id)
          return stats
            ? {
                ...peer,
                received_bytes: stats.received_bytes,
                sent_bytes: stats.sent_bytes,
                last_handshake_unix: stats.last_handshake_unix,
              }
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
      const status = await configApi.status(signal)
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
    const [config, status] = await Promise.all([configApi.get(), configApi.status()])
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
    if (policyPendingRef.current) throw new Error('Policy save in progress.')
    const session = sessionRef.current
    policyPendingRef.current = true
    setPolicySaving(true)
    try {
      await reloadPolicy()
      policyUncertainRef.current = false
      setPolicyUncertain(false)
      setPolicyError('')
      setPolicyConflict(null)
    } catch (e) {
      if (session === sessionRef.current) {
        setPolicyError(e instanceof Error ? e.message : 'Unable to reload policy.')
      }
      throw e
    } finally {
      if (session === sessionRef.current) {
        policyPendingRef.current = false
        setPolicySaving(false)
      }
    }
  }

  const savePolicy = async (changes: { id: string; allowed: string[] }[]) => {
    if (
      policyPendingRef.current ||
      policyUncertainRef.current ||
      configRevisionRef.current === null ||
      policyConflict
    ) {
      throw new Error('Review server policy before saving.')
    }
    const session = sessionRef.current
    const version = ++policyVersionRef.current
    let expected = configRevisionRef.current
    const current = () => session === sessionRef.current && version === policyVersionRef.current

    policyPendingRef.current = true
    setPolicySaving(true)
    setPolicyError('')
    invalidateLoads()
    try {
      if (revisionNeedsRefreshRef.current) {
        const latest = await configApi.get()
        if (!current()) return
        const policyKey = (items: Group[]) =>
          JSON.stringify(
            items
              .map(g => [g.id, [...(g.allowed_groups ?? [])].sort()])
              .sort((a, b) => String(a[0]).localeCompare(String(b[0]))),
          )
        if (policyKey(latest.groups) !== policyKey(groups)) throw new ApiError('Configuration changed', 409)
        expected = latest.revision
        configRevisionRef.current = expected
        revisionNeedsRefreshRef.current = false
      }
      const result = await configApi.save(expected, changes)
      if (!current()) return
      configRevisionRef.current = result.revision
      setGroups(result.groups)
      setToast('Policy saved')
    } catch (e) {
      if (!current()) return
      invalidateLoads()
      if (e instanceof ApiError && e.status === 409) {
        try {
          const config = await configApi.get()
          if (current()) {
            setPolicyConflict(config)
            setPolicyError('Configuration changed elsewhere. Review server changes before saving.')
          }
        } catch {
          if (current()) {
            policyUncertainRef.current = true
            setPolicyUncertain(true)
            setPolicyError('Conflict detected. Reload server policy to continue.')
          }
        }
        throw e
      }
      policyUncertainRef.current = true
      setPolicyUncertain(true)
      try {
        const config = await reloadPolicy(false)
        if (!current()) return
        policyUncertainRef.current = false
        setPolicyUncertain(false)
        const matches = changes.every(change => {
          const group = config.groups.find(g => g.id === change.id)
          return (
            group &&
            JSON.stringify([...(group.allowed_groups ?? [])].sort()) ===
              JSON.stringify([...new Set(change.allowed)].sort())
          )
        })
        if (matches) {
          setGroups(config.groups)
          configRevisionRef.current = config.revision
          setPolicyError('Response unconfirmed; active server policy matches your changes.')
          return
        }
        if (config.revision !== expected) setPolicyConflict(config)
        setPolicyError('Save failed. Server policy reloaded; your draft is retained for review.')
      } catch {
        if (current()) setPolicyError('Save unconfirmed. Reload server policy to continue.')
      }
      throw e
    } finally {
      if (current()) {
        invalidateLoads()
        policyPendingRef.current = false
        setPolicySaving(false)
      }
    }
  }

  const resolveConflict = () => {
    if (!policyConflict) return
    setGroups(policyConflict.groups)
    configRevisionRef.current = policyConflict.revision
    revisionNeedsRefreshRef.current = false
    setPolicyConflict(null)
    setPolicyError('Review the resulting policy, then Save to apply.')
  }

  const login = async (e: React.FormEvent) => {
    e.preventDefault()
    const candidate = token.trim()
    if (!candidate) return
    setLoginBusy(true)
    setLoginError('')
    const session = ++sessionRef.current
    rememberToken(candidate)
    try {
      const setupStatus = await setupApi.get()
      if (session !== sessionRef.current) return
      setSetup(setupStatus)
      if (setupStatus.configured) {
        const response = await client.GET('/api/peers')
        if (session !== sessionRef.current) return
        if (response.error || !response.data) throw new Error('Invalid token or insufficient access.')
        setPeers(response.data)
      }
      setConnected(true)
    } catch (err) {
      if (session !== sessionRef.current) return
      rememberToken('')
      setLoginError(err instanceof Error ? err.message : 'Connection failed. Check the server and token.')
    } finally {
      if (session === sessionRef.current) setLoginBusy(false)
    }
  }

  const signOut = () => {
    if (policyDirtyRef.current && !confirm('Sign out and discard unsaved policy changes?')) return
    if (provision && !provisionRetained && !confirmDiscardConfig()) return
    resetTraffic(true)
    ++sessionRef.current
    ++policyVersionRef.current
    ++provisionGenerationRef.current
    policyPendingRef.current = false
    policyUncertainRef.current = false
    setPolicySaving(false)
    setPolicyUncertain(false)
    setPolicyError('')
    setConnected(false)
    setToken('')
    rememberToken('')
    configRevisionRef.current = null
    revisionNeedsRefreshRef.current = false
    setPolicyConflict(null)
    setRuntime(null)
    setRuntimeError('')
    setSampledAt(null)
    setPeers([])
    setGroups([])
    setForwards([])
    setSetup(null)
    setModal(null)
    setProvision(null)
    setProvisionRetained(false)
    setError('')
    setForwardsError('')
    setToast('')
    setLoginError('')
    setMobileNav(false)
    setBusy(false)
    pendingPeersRef.current.clear()
    setPendingPeers(new Set())
    settingsPendingRef.current = false
    setSettingsSaving(false)
    setSettingsError('')
    setSettingsVersion(0)
    setPolicyDirty(false)
    setPage('overview')
  }

  const updatePeer = async (peer: Peer, changes: UpdatePeer) => {
    if (!beginPeerMutation(peer.id)) return false
    const session = sessionRef.current
    invalidateLoads()
    setError('')
    try {
      const { data, error: err, response } = await client.PUT('/api/peers/{id}', {
        params: { path: { id: peer.id } },
        body: changes,
      })
      if (session !== sessionRef.current) return false
      if (err || !data) {
        throw new ApiError(err?.message ?? 'Update unconfirmed. Refresh peers before retrying.', response.status)
      }
      configurationChanged()
      setPeers(items =>
        items.map(item => (item.id === peer.id ? { ...item, name: data.name, enabled: data.enabled } : item)),
      )
      setToast(changes.name !== undefined ? 'Peer renamed' : data.enabled ? 'Peer enabled' : 'Peer disabled')
      return true
    } catch (e) {
      if (session !== sessionRef.current) return false
      throw new Error(mutationFailure(e, 'Update unconfirmed. Refresh peers before retrying.'))
    } finally {
      if (session === sessionRef.current) {
        configurationChanged()
        finishPeerMutation(peer.id)
      }
    }
  }

  const togglePeer = async (peer: Peer) => {
    try {
      await updatePeer(peer, { enabled: peer.enabled === false })
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Unable to update peer.')
    }
  }

  const movePeer = async (peer: Peer, groupId: string) => {
    if (!beginPeerMutation(peer.id)) return
    const session = sessionRef.current
    invalidateLoads()
    setError('')
    try {
      const r = await client.PUT('/api/peers/{id}/group', {
        params: { path: { id: peer.id } },
        body: { group_id: groupId },
      })
      if (session !== sessionRef.current) return
      if (r.error || !r.data) throw new Error('Move unconfirmed. Refresh to check the group.')
      configurationChanged()
      setPeers(v => v.map(x => (x.id === peer.id ? { ...x, group_id: r.data!.group_id } : x)))
      setToast('Group updated')
    } catch (e) {
      if (session === sessionRef.current) setError(mutationFailure(e, 'Unable to move peer.'))
    } finally {
      if (session === sessionRef.current) {
        configurationChanged()
        finishPeerMutation(peer.id)
      }
    }
  }

  const deletePeer = async (peer: Peer) => {
    if (pendingPeersRef.current.has(peer.id)) return
    if (!confirm(`Remove peer "${peer.name}"? Its configuration will stop working.`)) return
    if (!beginPeerMutation(peer.id)) return
    const session = sessionRef.current
    invalidateLoads()
    setError('')
    try {
      const r = await client.DELETE('/api/peers/{id}', { params: { path: { id: peer.id } } })
      if (session !== sessionRef.current) return
      if (r.error) throw new Error('Deletion unconfirmed. Refresh to check the current state.')
      configurationChanged()
      setPeers(v => v.filter(x => x.id !== peer.id))
      setForwards(v => v.filter(x => x.target_peer_id !== peer.id))
      setToast('Peer removed')
    } catch (e) {
      if (session === sessionRef.current) setError(mutationFailure(e, 'Unable to delete peer.'))
    } finally {
      if (session === sessionRef.current) {
        configurationChanged()
        finishPeerMutation(peer.id)
      }
    }
  }

  const deleteGroup = async (group: Group) => {
    if (policyPendingRef.current || policyUncertainRef.current) return
    if (!confirm(`Delete group "${group.name}"?`)) return
    const session = sessionRef.current
    try {
      const r = await client.DELETE('/api/groups/{id}', { params: { path: { id: group.id } } })
      if (session !== sessionRef.current) return
      if (!r.error) {
        configurationChanged()
        setGroups(v =>
          v
            .filter(x => x.id !== group.id)
            .map(x => ({ ...x, allowed_groups: (x.allowed_groups ?? []).filter(id => id !== group.id) })),
        )
        setForwards(v => v.map(f => ({ ...f, allowed_group_ids: f.allowed_group_ids.filter(id => id !== group.id) })))
        setToast('Group deleted')
      } else {
        setError('Deletion unconfirmed. Refresh before retrying.')
      }
    } catch (e) {
      if (session === sessionRef.current) setError(mutationFailure(e, 'Unable to delete group.'))
    }
  }

  const deleteForward = async (forward: Forward) => {
    if (!confirm(`Delete forward "${forward.name}"?`)) return
    const session = sessionRef.current
    try {
      await forwardsApi.remove(forward.id)
      if (session !== sessionRef.current) return
      configurationChanged()
      setForwards(v => v.filter(x => x.id !== forward.id))
      setToast('Forward deleted')
    } catch (e) {
      if (session === sessionRef.current) {
        setError(mutationFailure(e, 'Deletion unconfirmed. Refresh before retrying.'))
      }
    }
  }

  const saveSettings = async (defaults: Pick<NetworkSettings, 'endpoint' | 'persistent_keepalive'>) => {
    const session = sessionRef.current
    if (settingsPendingRef.current) return
    settingsPendingRef.current = true
    setSettingsSaving(true)
    setSettingsError('')
    invalidateLoads()
    try {
      const settings = await setupApi.update(defaults)
      if (session !== sessionRef.current) return
      setSetup({ configured: true, settings })
      setSettingsVersion(v => v + 1)
      setToast('Settings saved')
    } catch (e) {
      if (session === sessionRef.current) {
        setSettingsError(mutationFailure(e, 'Unable to save settings.'))
      }
    } finally {
      if (session === sessionRef.current) {
        configurationChanged()
        settingsPendingRef.current = false
        setSettingsSaving(false)
      }
    }
  }

  const handleCreated = (kind: 'peer' | 'group', value: Group | Provision, session: number) => {
    if (!isSessionCurrent(session)) return
    configurationChanged()
    if (kind === 'peer') {
      ++provisionGenerationRef.current
      setModal(null)
      setProvisionRetained(false)
      setProvision(value as Provision)
      setPeers(v => appendResource(v, (value as Provision).peer))
    } else {
      setGroups(v => appendResource(v, value as Group))
      setModal(null)
      setToast('Group created')
    }
  }

  const handleForwardSaved = (forward: Forward, isEdit: boolean, session: number) => {
    if (!isSessionCurrent(session)) return
    configurationChanged()
    setForwards(prev =>
      isEdit ? prev.map(item => (item.id === forward.id ? forward : item)) : appendResource(prev, forward),
    )
    setModal(null)
    setToast(isEdit ? 'Forward updated' : 'Forward created')
  }

  const markProvisionRetained = (session: number, generation: number) => {
    if (session === sessionRef.current && generation === provisionGenerationRef.current) {
      setProvisionRetained(true)
    }
  }

  const closeProvision = (session: number, generation: number) => {
    if (session !== sessionRef.current || generation !== provisionGenerationRef.current) return
    ++provisionGenerationRef.current
    setProvision(null)
  }

  const stats = useMemo(
    () => ({
      online: peers.filter(p => isPeerOnline(p)).length,
      transferred: peers.reduce((sum, p) => sum + p.received_bytes, 0),
    }),
    [peers],
  )

  return {
    token,
    setToken,
    connected,
    loginError,
    loginBusy,
    login,
    signOut,
    setup,
    setSetup,
    page,
    navigate,
    mobileNav,
    setMobileNav,
    peers,
    groups,
    forwards,
    runtime,
    runtimeError,
    sampledAt,
    traffic,
    stats,
    busy,
    error,
    forwardsError,
    toast,
    setToast,
    load,
    modal,
    setModal,
    provision,
    provisionRetained,
    activeSession: sessionRef.current,
    activeProvisionGeneration: provisionGenerationRef.current,
    isSessionCurrent,
    invalidateLoads,
    configurationChanged,
    pendingPeers,
    updatePeer,
    togglePeer,
    movePeer,
    deletePeer,
    deleteGroup,
    deleteForward,
    canCreateGroup: !policyPendingRef.current && !policyUncertainRef.current,
    policyDirty,
    setPolicyDirty,
    policySaving,
    policyUncertain,
    policyError,
    policyConflict,
    savePolicy,
    recoverPolicy,
    resolveConflict,
    settingsSaving,
    settingsError,
    settingsVersion,
    saveSettings,
    handleCreated,
    handleForwardSaved,
    markProvisionRetained,
    closeProvision,
  }
}
