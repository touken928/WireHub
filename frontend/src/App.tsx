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

  if (!hub.connected) return <LoginPage onLogin={hub.login} />
  if (hub.setup && !hub.setup.configured) return <SetupPage onSubmit={hub.setupNetwork} />

  const subnet = hub.setup?.settings?.subnet ?? ''
  const hubAddress = hubAddressFromSubnet(subnet)
  const policyLocked = hub.policy.saving || hub.policy.uncertain || !!hub.policy.conflict
  const openCreateGroup = () => { if (!policyLocked) hub.setModal({ kind: 'group' }) }

  const headerMeta =
    hub.page === 'peers' ? <span className="heading-count mono">{hub.peers.length} peers</span>
      : hub.page === 'groups' ? <span className="heading-count mono">{hub.groups.length} groups</span>
        : hub.page === 'forwards' ? (
          <span className="heading-pill">
            <Shield size={12} />
            <span>Internal only</span>
            {hubAddress && <code className="mono">{hubAddress}</code>}
          </span>
        ) : undefined

  const createAction =
    hub.page === 'peers' ? { label: 'New peer', onClick: () => hub.setModal({ kind: 'peer' }) }
      : hub.page === 'groups' ? { label: 'New group', disabled: policyLocked, onClick: openCreateGroup }
        : hub.page === 'forwards' ? { label: 'New forward', onClick: () => hub.setModal({ kind: 'forward' }) }
          : null

  const headerAction = createAction ? (
    <button type="button" className="button button-primary" disabled={createAction.disabled} onClick={createAction.onClick}>
      <Plus size={15} />
      {createAction.label}
    </button>
  ) : undefined

  const currentProvision = hub.provision?.data

  return (
    <>
      <AppShell
        page={hub.page}
        onNavigate={hub.navigate}
        subnet={subnet || undefined}
        counts={{ peers: hub.peers.length, groups: hub.groups.length, forwards: hub.forwards.length }}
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
          <OverviewPage peers={hub.peers} traffic={hub.traffic} settings={hub.setup?.settings ?? null} setPage={hub.navigate} />
        )}
        {hub.page === 'peers' && (
          <PeersPage
            peers={hub.peers}
            groups={hub.groups}
            pendingPeers={hub.pendingPeers}
            onCreate={() => hub.setModal({ kind: 'peer' })}
            onToast={hub.setToast}
            onRename={(peer, name) => hub.updatePeer(peer, { name })}
            onToggle={hub.togglePeer}
            onMove={hub.movePeer}
            onDelete={hub.deletePeer}
          />
        )}
        {hub.page === 'groups' && (
          <GroupsPage
            groups={hub.groups}
            peers={hub.peers}
            policy={hub.policy}
            onResolveConflict={hub.resolveConflict}
            onDirtyChange={hub.setPolicyDirty}
            onCreate={openCreateGroup}
            onDelete={hub.deleteGroup}
            onSavePolicy={hub.savePolicy}
            onReload={hub.recoverPolicy}
          />
        )}
        {hub.page === 'forwards' && (
          <ForwardsPage
            forwards={hub.forwards}
            subnet={subnet}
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
            savedVersion={hub.settingsState.version}
            saving={hub.settingsState.saving}
            error={hub.settingsState.error}
            onSave={hub.saveSettings}
          />
        )}
      </AppShell>

      {hub.modal?.kind === 'forward' && (
        <ForwardDialog
          key={hub.modal.id ?? 'new'}
          forwardId={hub.modal.id}
          groups={hub.groups}
          peers={hub.peers}
          forwards={hub.forwards}
          subnet={subnet}
          onLoad={hub.loadForward}
          onSave={hub.saveForward}
          onClose={() => hub.setModal(null)}
        />
      )}

      {hub.modal && hub.modal.kind !== 'forward' && (
        <CreateDialog
          key={hub.modal.kind}
          kind={hub.modal.kind}
          groups={hub.groups}
          onCreatePeer={hub.createPeer}
          onCreateGroup={hub.createGroup}
          onClose={() => hub.setModal(null)}
        />
      )}

      {hub.provision && currentProvision && (
        <ProvisionDialog
          key={currentProvision.peer.id}
          data={currentProvision}
          retained={hub.provision.retained}
          group={groupName(hub.groups, currentProvision.peer.group_id)}
          onRetained={() => hub.markProvisionRetained(currentProvision)}
          onClose={() => hub.closeProvision(currentProvision)}
        />
      )}
    </>
  )
}
