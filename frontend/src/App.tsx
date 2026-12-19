import { Plus, Shield } from 'lucide-react'
import '@xyflow/react/dist/style.css'
import AppShell from './components/layout/AppShell'
import ForwardDialog from './components/forwards/ForwardDialog'
import CreateDialog from './components/modals/CreateDialog'
import ProvisionDialog from './components/modals/ProvisionDialog'
import { useWireHub } from './hooks/useWireHub'
import LoginPage from './pages/LoginPage'
import SetupPage from './pages/SetupPage'
import OverviewPage from './pages/OverviewPage'
import PeersPage from './pages/PeersPage'
import GroupsPage from './pages/GroupsPage'
import ForwardsPage from './pages/ForwardsPage'
import SettingsPage from './pages/SettingsPage'
import { groupName, hubAddressFromSubnet } from './types'

export default function App() {
  const hub = useWireHub()

  if (!hub.connected) {
    return (
      <LoginPage
        token={hub.token}
        setToken={hub.setToken}
        onSubmit={hub.login}
        error={hub.loginError}
        busy={hub.loginBusy}
      />
    )
  }

  if (hub.setup && !hub.setup.configured) {
    return (
      <SetupPage
        onConfigured={settings => {
          hub.setSetup({ configured: true, settings })
          hub.navigate('overview')
        }}
      />
    )
  }

  const subnet = hub.setup?.settings?.subnet ?? ''
  const hubAddress = hubAddressFromSubnet(subnet)
  const policyLocked = hub.policySaving || hub.policyUncertain || !!hub.policyConflict

  const headerMeta =
    hub.page === 'peers' ? (
      <span className="heading-count mono">{hub.peers.length} peers</span>
    ) : hub.page === 'groups' ? (
      <span className="heading-count mono">{hub.groups.length} groups</span>
    ) : hub.page === 'forwards' ? (
      <span className="heading-pill">
        <Shield size={12} />
        <span>Internal only</span>
        {hubAddress && <code className="mono">{hubAddress}</code>}
      </span>
    ) : undefined

  const headerAction =
    hub.page === 'peers' ? (
      <button type="button" className="button button-primary" onClick={() => hub.setModal({ kind: 'peer' })}>
        <Plus size={15} />
        New peer
      </button>
    ) : hub.page === 'groups' ? (
      <button
        type="button"
        className="button button-primary"
        disabled={policyLocked}
        onClick={() => {
          if (hub.canCreateGroup) hub.setModal({ kind: 'group' })
        }}
      >
        <Plus size={15} />
        New group
      </button>
    ) : hub.page === 'forwards' ? (
      <button type="button" className="button button-primary" onClick={() => hub.setModal({ kind: 'forward' })}>
        <Plus size={15} />
        New forward
      </button>
    ) : undefined

  return (
    <>
      <AppShell
        page={hub.page}
        onNavigate={hub.navigate}
        mobileNav={hub.mobileNav}
        setMobileNav={hub.setMobileNav}
        subnet={subnet || undefined}
        peerCount={hub.peers.length}
        groupCount={hub.groups.length}
        forwardCount={hub.forwards.length}
        runtime={hub.runtime}
        runtimeError={hub.runtimeError}
        sampledAt={hub.sampledAt}
        busy={hub.busy}
        error={hub.error}
        toast={hub.toast}
        headerMeta={headerMeta}
        headerAction={headerAction}
        onRefresh={() => void hub.load()}
        onSignOut={hub.signOut}
      >
        {hub.page === 'overview' && (
          <OverviewPage
            peers={hub.peers}
            stats={hub.stats}
            traffic={hub.traffic}
            settings={hub.setup?.settings ?? null}
            setPage={hub.navigate}
          />
        )}

        {hub.page === 'peers' && (
          <PeersPage
            peers={hub.peers}
            groups={hub.groups}
            onCreate={() => hub.setModal({ kind: 'peer' })}
            pendingPeers={hub.pendingPeers}
            onCopied={() => hub.setToast('IP copied')}
            onCopyError={() => hub.setToast('Copy failed. Select the IP to copy it.')}
            onRename={(peer, name) => hub.updatePeer(peer, { name })}
            onToggle={hub.togglePeer}
            onMove={hub.movePeer}
            onDelete={hub.deletePeer}
          />
        )}

        {hub.page === 'groups' && (
          <GroupsPage
            conflict={hub.policyConflict}
            onResolveConflict={hub.resolveConflict}
            onDirtyChange={hub.setPolicyDirty}
            groups={hub.groups}
            peers={hub.peers}
            saving={hub.policySaving}
            uncertain={hub.policyUncertain}
            error={hub.policyError}
            onCreate={() => {
              if (hub.canCreateGroup) hub.setModal({ kind: 'group' })
            }}
            onDelete={hub.deleteGroup}
            onSavePolicy={hub.savePolicy}
            onReload={hub.recoverPolicy}
          />
        )}

        {hub.page === 'forwards' && (
          <ForwardsPage
            forwards={hub.forwards}
            subnet={subnet}
            loadError={hub.forwardsError}
            onRetry={() => void hub.load()}
            peers={hub.peers}
            groups={hub.groups}
            onCreate={() => hub.setModal({ kind: 'forward' })}
            onEdit={forward => hub.setModal({ kind: 'forward', id: forward.id })}
            onDelete={hub.deleteForward}
          />
        )}

        {hub.page === 'settings' && hub.setup?.settings && (
          <SettingsPage
            settings={hub.setup.settings}
            savedVersion={hub.settingsVersion}
            saving={hub.settingsSaving}
            error={hub.settingsError}
            onSave={hub.saveSettings}
          />
        )}
      </AppShell>

      {hub.modal?.kind === 'forward' && (
        <ForwardDialog
          key={hub.modal.id ?? 'new'}
          forwardId={hub.modal.id}
          session={hub.activeSession}
          isSessionCurrent={hub.isSessionCurrent}
          groups={hub.groups}
          peers={hub.peers}
          forwards={hub.forwards}
          subnet={subnet}
          onMutationStart={hub.invalidateLoads}
          onMutationSettled={hub.configurationChanged}
          onClose={() => hub.setModal(null)}
          onSaved={forward => hub.handleForwardSaved(forward, hub.modal?.kind === 'forward' && !!hub.modal.id, hub.activeSession)}
        />
      )}

      {hub.modal && hub.modal.kind !== 'forward' && (
        <CreateDialog
          key={`${hub.modal.kind}-${hub.modal.kind === 'peer' ? (hub.modal.groupId ?? '') : ''}`}
          kind={hub.modal.kind}
          defaultGroupId={hub.modal.kind === 'peer' ? hub.modal.groupId : undefined}
          session={hub.activeSession}
          isSessionCurrent={hub.isSessionCurrent}
          groups={hub.groups}
          onClose={() => hub.setModal(null)}
          onCreated={value => {
            if (hub.modal && hub.modal.kind !== 'forward') {
              hub.handleCreated(hub.modal.kind, value, hub.activeSession)
            }
          }}
        />
      )}

      {hub.provision && (
        <ProvisionDialog
          data={hub.provision}
          retained={hub.provisionRetained}
          onRetained={() => hub.markProvisionRetained(hub.activeSession, hub.activeProvisionGeneration)}
          group={groupName(hub.groups, hub.provision.peer.group_id)}
          onClose={() => hub.closeProvision(hub.activeSession, hub.activeProvisionGeneration)}
        />
      )}
    </>
  )
}
