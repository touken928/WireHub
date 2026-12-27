import createClient from 'openapi-fetch'
import type { paths } from './schema'
import type { NewForward, SettingsRequest, SetupRequest, UpdatePeer } from '../types'

const client = createClient<paths>({ baseUrl: '' })

let currentToken = ''
client.use({
  onRequest({ request }) {
    if (currentToken) request.headers.set('Authorization', `Bearer ${currentToken}`)
    else request.headers.delete('Authorization')
    return request
  },
})

export function rememberToken(token: string) {
  currentToken = token
}

export class ApiError extends Error {
  constructor(
    message: string,
    readonly status: number,
    readonly code?: string,
    readonly persistedRevision?: number,
  ) {
    super(message)
    this.name = 'ApiError'
  }
}

export function mutationFailure(error: unknown, fallback: string): string {
  const message = error instanceof Error ? error.message : ''
  if (/\b503\b|\b5\d\d\b|network|fetch failed|failed to fetch|networkerror/i.test(message)) {
    return 'Result unconfirmed. Refresh to check the current state before retrying.'
  }
  return message || fallback
}

function throwApiError(status: number, payload: unknown): never {
  const obj = payload && typeof payload === 'object' ? (payload as { message?: unknown; code?: string; persisted_revision?: number }) : undefined
  const detail = obj?.message !== undefined ? String(obj.message) : typeof payload === 'string' ? payload.trim() : ''
  throw new ApiError(detail || `Request failed (${status})`, status, obj?.code, obj?.persisted_revision)
}

function unwrap<T>({ data, error, response }: { data?: T; error?: unknown; response: Response }): T {
  if (!response.ok || data === undefined) throwApiError(response.status, error)
  return data
}

function unwrapEmpty({ error, response }: { error?: unknown; response: Response }) {
  if (!response.ok) throwApiError(response.status, error)
}

const ifMatch = (revision: number) => ({ 'If-Match': `"${revision}"` })
const noStore = { cache: 'no-store' as const }

export const api = {
  config: async () => unwrap(await client.GET('/api/config', noStore)),
  status: async (signal?: AbortSignal) => unwrap(await client.GET('/api/status', { ...noStore, signal })),
  savePolicy: async (revision: number, changes: { id: string; allowed: string[] }[]) =>
    unwrap(
      await client.PATCH('/api/policy', {
        params: { header: ifMatch(revision) },
        body: { changes: changes.map(({ id, allowed }) => ({ group_id: id, allowed_groups: allowed })) },
      }),
    ),
  setup: async () => unwrap(await client.GET('/api/settings', noStore)),
  createSetup: async (body: SetupRequest) => unwrap(await client.POST('/api/settings', { body, ...noStore })),
  updateSettings: async (body: SettingsRequest) => unwrap(await client.PUT('/api/settings', { body, ...noStore })),
  peers: async (signal?: AbortSignal) => unwrap(await client.GET('/api/peers', { ...noStore, signal })),
  createPeer: async (name: string, group_id: string) => unwrap(await client.POST('/api/peers', { body: { name, group_id } })),
  updatePeer: async (id: string, body: UpdatePeer) =>
    unwrap(await client.PATCH('/api/peers/{id}', { params: { path: { id } }, body })),
  deletePeer: async (id: string) => unwrapEmpty(await client.DELETE('/api/peers/{id}', { params: { path: { id } } })),
  createGroup: async (name: string) => unwrap(await client.POST('/api/groups', { body: { name } })),
  deleteGroup: async (id: string) => unwrapEmpty(await client.DELETE('/api/groups/{id}', { params: { path: { id } } })),
  createForward: async (body: NewForward) => unwrap(await client.POST('/api/forwards', { body })),
  updateForward: async (id: string, revision: number, body: NewForward) =>
    unwrap(await client.PUT('/api/forwards/{id}', { params: { path: { id }, header: ifMatch(revision) }, body })),
  deleteForward: async (id: string) => unwrapEmpty(await client.DELETE('/api/forwards/{id}', { params: { path: { id } } })),
}
