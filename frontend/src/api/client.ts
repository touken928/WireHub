import createClient from 'openapi-fetch'
import type { components, paths } from './schema'

export const client = createClient<paths>({ baseUrl: '' })

let currentToken = ''
client.use({ onRequest({ request }) { if (currentToken) request.headers.set('Authorization', `Bearer ${currentToken}`); else request.headers.delete('Authorization'); return request } })

export type Forward = components['schemas']['Forward']
export type NewForward = components['schemas']['NewForward']

export type NetworkSettings = components['schemas']['NetworkSettings']
export type SetupStatus = components['schemas']['SetupStatus']
export type SetupRequest = components['schemas']['SetupRequest']
export type Configuration = components['schemas']['Configuration']
export type RuntimeStatus = components['schemas']['RuntimeStatus']
export type PolicyResult = components['schemas']['PolicyResult']
export type SettingsRequest = components['schemas']['SettingsRequest']

export class ApiError extends Error {
  constructor(message: string, readonly status: number, readonly code?: string, readonly persistedRevision?: number) { super(message); this.name = 'ApiError' }
}

export const mutationFailure = (error: unknown, fallback: string) => {
  const message = error instanceof Error ? error.message : ''
  if (/\b503\b|\b5\d\d\b|network|fetch failed|failed to fetch|networkerror/i.test(message)) return 'Result unconfirmed. Refresh to check the current state before retrying.'
  return message || fallback
}

function throwApiError(status: number, payload: unknown): never {
  const detail = payload && typeof payload === 'object' && 'message' in payload
    ? String((payload as { message: unknown }).message)
    : typeof payload === 'string' ? payload.trim() : ''
  const structured = payload && typeof payload === 'object' ? payload as { code?: string; persisted_revision?: number } : undefined
  throw new ApiError(detail || `Request failed (${status})`, status, structured?.code, structured?.persisted_revision)
}

function unwrap<T>({ data, error, response }: { data?: T; error?: unknown; response: Response }): T {
  if (!response.ok || data === undefined) throwApiError(response.status, error)
  return data
}

export const configApi = {
  async get(): Promise<Configuration> {
    return unwrap(await client.GET('/api/config', { cache: 'no-store' }))
  },
  async save(expected_revision: number, changes: { id: string; allowed: string[] }[]): Promise<PolicyResult> {
    return unwrap(await client.PUT('/api/policy', { body: { expected_revision, changes: changes.map(({ id, allowed }) => ({ group_id: id, allowed_groups: allowed })) }, cache: 'no-store' }))
  },
  async status(signal?: AbortSignal): Promise<RuntimeStatus> {
    return unwrap(await client.GET('/api/status', { cache: 'no-store', signal }))
  },
}

export const setupApi = {
  async get(): Promise<SetupStatus> {
    return unwrap(await client.GET('/api/setup', { cache: 'no-store' }))
  },
  async create(body: SetupRequest): Promise<NetworkSettings> {
    return unwrap(await client.POST('/api/setup', { body, cache: 'no-store' }))
  },
  async update(body: SettingsRequest): Promise<NetworkSettings> {
    return unwrap(await client.PUT('/api/settings', { body, cache: 'no-store' }))
  },
}

export const forwardsApi = {
  async list(): Promise<Forward[]> {
    return unwrap(await client.GET('/api/forwards'))
  },
  async create(body: NewForward): Promise<Forward> {
    return unwrap(await client.POST('/api/forwards', { body }))
  },
  async update(id: string, revision: number, body: NewForward): Promise<Forward> {
    return unwrap(await client.PUT('/api/forwards/{id}', { params: { path: { id }, header: { 'If-Match': `"${revision}"` } }, body }))
  },
  async remove(id: string) {
    const { error, response } = await client.DELETE('/api/forwards/{id}', { params: { path: { id } } })
    if (!response.ok) throwApiError(response.status, error)
  },
}
export function rememberToken(token: string) { currentToken = token }
