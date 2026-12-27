import type { components } from './api/schema'

type Schemas = components['schemas']
export type Peer = Schemas['Peer']
export type Group = Schemas['Group']
export type Provision = Schemas['PeerProvision']
export type UpdatePeer = Schemas['UpdatePeer']
export type Forward = Schemas['Forward']
export type NewForward = Schemas['NewForward']
export type NetworkSettings = Schemas['NetworkSettings']
export type SetupStatus = Schemas['SetupStatus']
export type SetupRequest = Schemas['SetupRequest']
export type SettingsRequest = Schemas['SettingsRequest']
export type Configuration = Schemas['Configuration']
export type RuntimeStatus = Schemas['RuntimeStatus']
export type PolicyResult = Schemas['PolicyResult']

export type Page = 'overview' | 'peers' | 'groups' | 'forwards' | 'settings'
export type ModalState = { kind: 'peer' } | { kind: 'group' } | { kind: 'forward'; id?: string }

const ALL_PEERS_GROUP_ID = '*'

type ForwardAccess = { kind: 'all' } | { kind: 'groups'; groupIds: string[] }

export function parseForwardAccess(allowedGroupIds: readonly string[]): ForwardAccess {
  return allowedGroupIds.includes(ALL_PEERS_GROUP_ID)
    ? { kind: 'all' }
    : { kind: 'groups', groupIds: [...allowedGroupIds] }
}

export function serializeForwardAccess(access: ForwardAccess): string[] {
  return access.kind === 'all' ? [ALL_PEERS_GROUP_ID] : access.groupIds
}

export const PAGE_TITLES: Record<Page, string> = {
  overview: 'Overview',
  peers: 'Peers',
  groups: 'Groups',
  forwards: 'Forwards',
  settings: 'Settings',
}

export function formatBytes(n: number): string {
  if (n > 1_000_000_000) return `${(n / 1_000_000_000).toFixed(1)} GB`
  if (n > 1_000_000) return `${(n / 1_000_000).toFixed(1)} MB`
  if (n > 1000) return `${(n / 1000).toFixed(0)} KB`
  return `${n} B`
}

export function formatRate(n: number): string {
  return `${formatBytes(Math.round(n))}/s`
}

export function timeAgo(unix?: number | null): string {
  if (!unix) return 'Never'
  const seconds = Math.max(0, Math.floor(Date.now() / 1000 - unix))
  if (seconds < 60) return `${seconds} s ago`
  if (seconds < 3600) return `${Math.floor(seconds / 60)} m ago`
  return `${Math.floor(seconds / 3600)} h ago`
}

export function handshakeAge(unix?: number | null): string {
  return unix ? timeAgo(unix) : 'Never connected'
}

export function isPeerOnline(peer: Peer, nowSec = Date.now() / 1000): boolean {
  return peer.enabled !== false && nowSec - (peer.last_handshake_unix ?? 0) < 180
}

export function sortPeersByIp(peers: readonly Peer[]): Peer[] {
  return [...peers].sort((a, b) => a.ipv4.localeCompare(b.ipv4, 'en', { numeric: true }))
}

export function groupName(groups: readonly Group[], id: string): string {
  return groups.find(g => g.id === id)?.name ?? 'Unassigned'
}

export function hubAddressFromSubnet(subnet?: string): string {
  return (subnet ?? '').replace(/\.0\/24$/, '.1')
}

export function appendResource<T extends { id: string }>(items: T[], created: T): T[] {
  return items.some(item => item.id === created.id) ? items : [...items, created]
}

export function isPrivateSubnet(value: string): boolean {
  const match = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.0\/24$/.exec(value.trim())
  if (!match || match.slice(1).some(part => Number(part) > 255 || String(Number(part)) !== part)) return false
  const [a, b] = match.slice(1).map(Number)
  return a === 10 || (a === 172 && b >= 16 && b <= 31) || (a === 192 && b === 168)
}

function isEndpoint(value: string): boolean {
  const match = /^([^:\s/]+):(\d{1,5})$/.exec(value.trim())
  if (!match || Number(match[2]) < 1 || Number(match[2]) > 65535) return false
  const host = match[1]
  if (/^[\d.]+$/.test(host)) {
    return /^(\d{1,3}\.){3}\d{1,3}$/.test(host) && host.split('.').every(part => Number(part) <= 255)
  }
  return (
    host.length <= 253 &&
    /^(?:[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?)(?:\.(?:[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?))*$/.test(host)
  )
}

export function validateDefaults(endpoint: string, keepalive: string): string {
  if (!isEndpoint(endpoint)) return 'Use a hostname or IPv4 address with a port.'
  const n = Number(keepalive)
  if (!keepalive.trim() || !Number.isInteger(n) || n < 0 || n > 65535) {
    return 'Keepalive must be an integer from 0 to 65535.'
  }
  return ''
}

export function confirmDiscardConfig(): boolean {
  return confirm(
    'Discard this configuration? Its private key is shown only once and cannot be recovered. If you have not saved it, delete this peer and create a new one to get another configuration.',
  )
}
