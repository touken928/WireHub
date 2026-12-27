import assert from 'node:assert/strict'
import { createServer } from 'node:http'
import { readFile, mkdir, writeFile } from 'node:fs/promises'
import { resolve, extname } from 'node:path'
import { chromium } from 'playwright'
import jsQR from 'jsqr'

const requestedScenarios = (process.env.WIREHUB_UI_SCENARIOS ?? '').split(',').filter(Boolean)

const peerConfig = '[Interface]\nPrivateKey = fixture-only\nAddress = 10.77.0.4/32\n\n[Peer]\nPublicKey = fixture-public-key\nAllowedIPs = 0.0.0.0/0\nEndpoint = vpn.example.com:51820\nPersistentKeepalive = 25\n'

// Exercise the production bundle against isolated API fixtures; never touch a running hub.
const dist = resolve(import.meta.dirname, '../dist')
const screenshots = resolve(import.meta.dirname, '../../artifacts/ui', new Date().toISOString().replace(/[:.]/g, '-'))
await mkdir(screenshots, { recursive: true })
console.log(`UI artifacts: ${screenshots}`)
const server = createServer(async (req, res) => {
  try {
    const pathname = new URL(req.url, 'http://localhost').pathname
    const file = pathname.startsWith('/assets/') ? resolve(dist, `.${pathname}`) : resolve(dist, 'index.html')
    if (!file.startsWith(dist + '/')) { res.writeHead(403).end(); return }
    const body = await readFile(file)
    res.setHeader('Content-Type', ({ '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css' })[extname(file)] ?? 'application/octet-stream')
    res.end(body)
  } catch { res.writeHead(404).end() }
})
await new Promise(r => server.listen(0, '127.0.0.1', r))
const url = `http://127.0.0.1:${server.address().port}`
let browser, page
try {
  browser = await chromium.launch({ channel: 'chrome', headless: true })
  console.log(`UI fixture: production bundle, Chrome ${browser.version()}, isolated loopback API, desktop 1440×1000 / mobile 390×844`)
  page = await browser.newPage({ viewport: { width: 1440, height: 1000 }, reducedMotion: 'reduce' })
  // The clock ticks normally except when a scenario explicitly advances or pauses it.
  await page.clock.install()
  await page.context().tracing.start({ screenshots: true, snapshots: true, sources: true })
  const runtimeErrors = []
  page.on('pageerror', error => runtimeErrors.push(error.message))
  let acceptDialog = true, dialogCount = 0
  page.on('dialog', dialog => { dialogCount++; return acceptDialog ? dialog.accept() : dialog.dismiss() })
  let groups = [
    { id: 'engineering', name: 'Engineering', allowed_groups: [] },
    { id: 'operations', name: 'Operations', allowed_groups: [] },
    { id: 'services', name: 'Services', allowed_groups: [] },
  ]
  let peers = [
    { id: 'mac', name: 'MacBook Pro', group_id: 'engineering', ipv4: '10.77.0.2', public_key: 'fixture', sent_bytes: 1820000, received_bytes: 4600000, last_handshake_unix: Math.floor(Date.now() / 1000) },
    { id: 'server', name: 'Build server', group_id: 'services', ipv4: '10.77.0.3', public_key: 'fixture', sent_bytes: 65400000, received_bytes: 87600000, last_handshake_unix: null },
  ]
  let forwards = [{ id: 'docs', name: 'Internal docs', protocol: 'tcp', listen_port: 8080, target_port: 8080, target_peer_id: 'server', allowed_group_ids: ['engineering'] }]
  let settings = { subnet: '10.77.0.0/24', endpoint: 'vpn.example.com:51820', persistent_keepalive: 25 }
  let revision = 0, appliedRevision = 0, runtimeReady = true, failStatus = false
  let configured = true, failSave = false, failReload = false, partialSave = false, commitAclThenFail = false
  let failSettings = false
  let failPeers = false
  let loseSettingsResponse = false, peerCreateError = '', failForwardActivation = false
  const reads = []
  let setupCreateStatus = 200, setupCreateError = ''
  const mutations = []
  // Capture the response at request time, then explicitly release it after a mutation.
  // No timing sleeps: each race is ordered by the request/response barriers below.
  const heldResponses = new Map()
  const heldAclCommits = new Map()
  const pendingReleases = new Set()
  const holdNext = (method, path, match = null) => {
    const key = `${method} ${path}`
    assert.ok(!heldResponses.has(key), `Only one pending barrier for ${key}`)
    let seen, release
    const requested = new Promise(resolve => { seen = resolve })
     const released = new Promise(resolve => { release = resolve })
     pendingReleases.add(release)
    heldResponses.set(key, { seen, released, match })
    return { requested, release: async () => {
      const response = page.waitForResponse(r => r.request().method() === method && new URL(r.url()).pathname === path)
       release()
       await (await response).finished()
       pendingReleases.delete(release)
    } }
  }
  // Unlike a held acknowledgement, this barrier prevents the server mutation
  // itself. GET snapshots taken before release therefore contain the old ACL.
  const holdAclCommit = id => {
    const path = '/api/policy'
    assert.ok(!heldAclCommits.has(path))
    let seen, release
    const requested = new Promise(resolve => { seen = resolve })
    const released = new Promise(resolve => { release = resolve })
    heldAclCommits.set(path, { seen, released }); pendingReleases.add(release)
    return { requested, release: async () => {
      release(); pendingReleases.delete(release)
    } }
  }
  await page.route('**/api/**', async route => {
    const req = route.request(), path = new URL(req.url()).pathname, method = req.method(), body = req.postDataJSON()
    const respond = async response => {
      const key = `${method} ${path}`, held = heldResponses.get(key)
      if (held && (!held.match || await held.match())) { heldResponses.delete(key); held.seen(); await held.released }
      return route.fulfill(response)
    }
    const commitConfig = () => { revision++; appliedRevision = revision }
    const reply = (json, status = 200) => respond({ status, contentType: 'application/json', body: JSON.stringify(json) })
    const textError = (text, status) => respond({ status, contentType: 'text/plain; charset=utf-8', body: text })
    if (req.headers().authorization !== 'Bearer ui-test-token') return textError('unauthorized', 401)
    if (method === 'GET') reads.push(path)
    if (method !== 'GET') mutations.push({ method, path, body })
    if (path === '/api/setup') {
      if (method === 'POST') {
        if (setupCreateStatus !== 200) {
          if (setupCreateStatus === 409) { configured = true; settings = { subnet: '10.20.30.0/24', endpoint: 'saved.example.com:51820', persistent_keepalive: 25 } }
          if (setupCreateStatus === 503) { configured = true; settings = body }
          return textError(setupCreateError, setupCreateStatus)
        }
        settings = body; configured = true; commitConfig(); return reply(settings)
      }
      return reply({ configured, settings: configured ? settings : null })
    }
    if (path === '/api/settings') {
      if (failSettings) return textError('setup required', 409)
      settings = { ...settings, ...body }; commitConfig()
      if (loseSettingsResponse) return route.abort('failed')
      return reply(settings)
    }
    if (path === '/api/config') return failReload ? reply({}, 503) : reply({ revision, groups, peers, forwards, settings: configured ? settings : null })
    if (path === '/api/status') return failStatus ? reply({ message: 'Status unavailable' }, 503) : reply({ ready: runtimeReady, persisted_revision: revision, applied_revision: appliedRevision, last_activation_error: runtimeReady ? null : 'snapshot_rejected' })
        if (path === '/api/policy') {
      if (failSave || partialSave) return reply({ code: 'runtime_unavailable', message: 'Save failed' }, 503)
      const commit = heldAclCommits.get(path)
      if (commit) { heldAclCommits.delete(path); commit.seen(); await commit.released }
      if (body.expected_revision !== revision) return reply({ code: 'revision_conflict', message: 'Configuration changed', persisted_revision: revision }, 409)
      assert.ok(body.changes.length > 0)
      assert.equal(new Set(body.changes.map(change => change.group_id)).size, body.changes.length)
      for (const change of body.changes) assert.ok(groups.some(group => group.id === change.group_id), 'All batch sources exist')
      groups = groups.map(group => { const change = body.changes.find(change => change.group_id === group.id); return change ? { ...group, allowed_groups: [...new Set(change.allowed_groups)].sort() } : group })
      revision++; appliedRevision = revision
      if (commitAclThenFail) return reply({ code: 'activation_unconfirmed', message: 'Activation unconfirmed', persisted_revision: revision }, 503)
      return reply({ revision, applied_revision: appliedRevision, groups })
    }
    if (path === '/api/groups' && method === 'POST') { const group = { id: 'new-group', ...body, allowed_groups: [] }; groups.push(group); commitConfig(); return reply(group) }
    if (path.startsWith('/api/groups/') && method === 'DELETE') { const id = path.split('/')[3]; groups = groups.filter(g => g.id !== id); groups.forEach(g => { g.allowed_groups = g.allowed_groups.filter(to => to !== id) }); forwards = forwards.map(f => ({ ...f, allowed_group_ids: f.allowed_group_ids.filter(to => to !== id) })); commitConfig(); return route.fulfill({ status: 204 }) }
    if (path === '/api/peers' && method === 'GET') return failPeers ? reply({ message: 'Statistics unavailable' }, 503) : reply(peers)
    if (path === '/api/peers' && method === 'POST') { if (peerCreateError) return textError(peerCreateError, 409); const id = peers.some(p => p.id === 'new-peer') ? `new-peer-${peers.length}` : 'new-peer'; const peer = { ...peers[0], ...body, id, ipv4: '10.77.0.4' }; peers.push(peer); commitConfig(); return reply({ peer, config: peerConfig }) }
    if (/^\/api\/peers\/[^/]+$/.test(path) && method === 'PUT') {
      const peer = peers.find(p => p.id === path.split('/')[3])
      if (!peer) return reply({ message: 'peer not found' }, 404)
      if (body.name !== undefined && (!body.name.trim() || peers.some(p => p.id !== peer.id && p.name === body.name.trim()))) return reply({ message: 'peer name already exists' }, 409)
      Object.assign(peer, body); commitConfig(); return reply(peer)
    }
    if (path.endsWith('/group')) { const peer = peers.find(p => p.id === path.split('/')[3]); peer.group_id = body.group_id; commitConfig(); return reply(peer) }
    if (path.startsWith('/api/peers/') && method === 'DELETE') { const id = path.split('/')[3]; peers = peers.filter(p => p.id !== id); forwards = forwards.filter(f => f.target_peer_id !== id); commitConfig(); return route.fulfill({ status: 204 }) }
    assert.ok(path !== '/api/forwards' || method !== 'GET', 'Read forwards from the configuration snapshot')
    if (path === '/api/forwards' && method === 'POST') { const forward = { id: 'new-forward', ...body }; forwards.push(forward); commitConfig(); return reply(forward) }
    if (path.startsWith('/api/forwards/') && method === 'PUT') {
      const id = path.split('/')[3]
      if (req.headers()['if-match'] !== `"${revision}"`) return reply({ code: 'revision_conflict', message: 'Configuration changed. Reload and review before saving.' }, 409)
      if (!forwards.some(f => f.id === id)) return reply({ code: 'forward_not_found', message: 'forward not found' }, 404)
      if (forwards.some(f => f.id !== id && f.protocol === body.protocol && f.listen_port === body.listen_port)) return reply({ code: 'conflict', message: 'forward conflict' }, 409)
      const updated = { id, ...body }
      forwards = forwards.map(f => f.id === id ? updated : f); commitConfig()
      if (failForwardActivation) return reply({ code: 'activation_unconfirmed', message: 'Forward saved; runtime activation is unconfirmed. Reload before retrying.', persisted_revision: revision }, 503)
      return reply(updated)
    }
    if (path.startsWith('/api/forwards/') && method === 'DELETE') { forwards = forwards.filter(f => f.id !== path.split('/')[3]); commitConfig(); return route.fulfill({ status: 204 }) }
    return reply({}, 404)
  })
  const screenshot = async name => page.screenshot({ path: resolve(screenshots, `${name}.png`), fullPage: true })
  const english = async () => {
    const content = await page.evaluate(() => document.body.innerText + [...document.querySelectorAll('[aria-label], [placeholder], [title]')].map(e => [e.getAttribute('aria-label'), e.getAttribute('placeholder'), e.getAttribute('title')].join(' ')).join(' '))
    assert.ok(!/[\p{Script=Han}]/u.test(content), 'All UI text and accessible labels must be English')
    assert.equal(await page.locator('html').getAttribute('lang'), 'en')
  }
  const noOverflow = async () => assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), 'No page-level horizontal overflow')
  const login = async () => { await page.getByLabel('Access token').fill('ui-test-token'); await page.getByRole('button', { name: 'Connect', exact: true }).click(); await page.getByRole('heading', { name: 'Overview', exact: true }).waitFor() }
  const groupsVisible = async () => {
    const canvas = await page.locator('.graph-canvas').boundingBox()
    const boxes = await Promise.all(groups.map(g => node(g.id).boundingBox()))
    return boxes.every(b => b && b.x >= canvas.x && b.y >= canvas.y && b.x + b.width <= canvas.x + canvas.width && b.y + b.height <= canvas.y + canvas.height)
  }
  const navigate = async name => {
    const open = page.getByRole('button', { name: 'Open navigation', exact: true })
    if (await open.isVisible()) await open.click()
    await page.getByRole('navigation').getByRole('button', { name, exact: name === 'Settings' || name === 'Overview' }).click()
    await page.getByRole('heading', { name, exact: true, level: 1 }).waitFor()
    if (name === 'Groups' && groups.length) await poll(groupsVisible, 'Groups must fit the canvas on entry')
  }
  const node = id => page.locator(`.react-flow__node[data-id="${id}"]`)
  const edge = () => page.locator('.react-flow__edge')
  const poll = async (predicate, message) => { for (let i = 0; i < 50; i++) { if (await predicate()) return; await page.waitForTimeout(100) } assert.fail(message) }
  const connect = async (from, to) => {
    const a = await node(from).boundingBox(), b = await node(to).boundingBox()
    const dx = b.x - a.x, dy = b.y - a.y
    const side = Math.abs(dx) > Math.abs(dy) ? (dx > 0 ? 'right' : 'left') : (dy > 0 ? 'bottom' : 'top')
    const opposite = { right: 'left', left: 'right', top: 'bottom', bottom: 'top' }[side]
    const start = await node(from).locator(`[data-handleid="${side}"]`).boundingBox()
    const end = await node(to).locator(`[data-handleid="${opposite}"]`).boundingBox()
    await page.mouse.move(start.x + start.width / 2, start.y + start.height / 2)
    await page.mouse.down()
    await page.mouse.move(end.x + end.width / 2, end.y + end.height / 2, { steps: 20 })
    await page.mouse.up()
  }
  const sorted = values => [...values].sort()
  const fixtureAcl = () => Object.fromEntries(groups.map(g => [g.id, sorted(g.allowed_groups)]))
  const graphAcl = async () => {
    const allowed = Object.fromEntries(groups.map(g => [g.id, []]))
    const ids = new Map(groups.map(g => [g.name, g.id]))
    for (const g of groups) {
      if (await node(g.id).getByLabel('Intra-group access allowed', { exact: true }).count()) allowed[g.id].push(g.id)
    }
    for (const label of await edge().evaluateAll(edges => edges.map(e => e.getAttribute('aria-label')))) {
      const [from, direction, to] = label.split(/ (→|↔) /)
      assert.ok(ids.has(from) && ids.has(to), `Known groups in ${label}`)
      allowed[ids.get(from)].push(ids.get(to))
      if (direction === '↔') allowed[ids.get(to)].push(ids.get(from))
    }
    return Object.fromEntries(Object.entries(allowed).map(([id, values]) => [id, sorted(values)]))
  }
  const save = async (changes, { checkToast = false, expireToast = false } = {}) => {
    // Capture the intended ACL before the fixture mutates. A clean canvas alone
    // can also mean a failed save reloaded old rules, or a stale draft was lost.
    const expected = { ...fixtureAcl(), ...Object.fromEntries(Object.entries(changes).map(([id, values]) => [id, sorted(values)])) }
    await poll(async () => JSON.stringify(await graphAcl()) === JSON.stringify(expected), 'Draft graph matches intended ACL before save')
    const changed = groups.filter(g => JSON.stringify(sorted(g.allowed_groups)) !== JSON.stringify(expected[g.id]))
    assert.ok(changed.length, 'Save must have an actual ACL mutation')
    assert.ok(await page.getByRole('button', { name: 'Save', exact: true }).isEnabled(), 'Dirty policy enables Save')
    await page.getByText('Unsaved changes', { exact: true }).waitFor()
    // Register before clicking, and match this save's PUT payload, never an old
    // GET or a toast left over from a previous successful save.
    const responses = changed.map(g => page.waitForResponse(r => r.request().method() === 'PUT'
      && new URL(r.url()).pathname === '/api/policy'
      && JSON.stringify(sorted(r.request().postDataJSON().changes.find(change => change.group_id === g.id)?.allowed_groups ?? [])) === JSON.stringify(expected[g.id])))
    const toast = checkToast ? page.getByText('Policy saved', { exact: true }).waitFor() : null
    const held = expireToast ? [holdNext('PUT', '/api/policy')] : []
    const [_, ...confirmed] = await Promise.all([
      (async () => {
        await page.getByRole('button', { name: 'Save', exact: true }).click()
        if (held.length) {
          await Promise.all(held.map(h => h.requested))
          assert.ok(await page.getByRole('button', { name: 'Saving', exact: true }).isDisabled(), 'Held mutation keeps Save busy')
          assert.ok(await page.getByRole('switch', { name: 'Intra-group access' }).isDisabled(), 'Held mutation locks ACL editing')
          await page.getByText('Unsaved changes', { exact: true }).waitFor()
          await Promise.all(held.map(h => h.release()))
        }
      })(),
      ...responses,
    ])
    for (const [index, response] of confirmed.entries()) {
      assert.equal(await response.finished(), null, 'ACL response completes without network error')
      assert.equal(response.status(), 200, 'This ACL mutation succeeded')
      const payload = await response.json()
      const group = payload.groups.find(group => group.id === changed[index].id)
      assert.equal(group.id, changed[index].id)
      assert.deepEqual(sorted(group.allowed_groups), expected[group.id], 'Mutation response confirms intended ACL')
    }
    assert.deepEqual(fixtureAcl(), expected, 'Authoritative fixture confirms every group ACL')
    await page.waitForFunction(() => {
      const button = [...document.querySelectorAll('.graph-actions button')].find(b => b.textContent === 'Save')
      return button?.disabled && document.querySelector('.graph-status')?.textContent === 'Policy canvas'
        && !document.querySelector('[aria-label="Discard changes"]')
    })
    if (toast) await toast // Keep explicit success-notification coverage on the first save.
    if (expireToast) {
      // Deterministically model a delayed test observer, not a slower server.
      // Advance the real 2800 ms toast deadline without a wall-clock sleep.
      await page.clock.runFor(2801)
      assert.equal(await page.getByText('Policy saved', { exact: true }).count(), 0, 'Regression observes the save after its toast expires')
    }
    assert.ok(await page.getByRole('button', { name: 'Save', exact: true }).isDisabled(), 'Confirmed policy remains clean after settlement')
    assert.equal(await page.getByRole('alert').count(), 0, 'Successful save has no reload/error alert')
    assert.deepEqual(await graphAcl(), expected, 'Persistent UI matches authoritative saved ACL, including self-access')
  }
  const refresh = page.getByRole('button', { name: 'Refresh data', exact: true })
  const refreshSettled = () => page.waitForFunction(() => !document.querySelector('[aria-label="Refresh data"]').disabled)
  const staleRefresh = async path => {
    await refreshSettled()
    // Ignore background 1 s traffic polls that fire before Refresh is clicked.
    const held = holdNext('GET', path, () => refresh.isDisabled())
    await refresh.click(); await held.requested
    assert.ok(await refresh.isDisabled(), 'Refresh is busy until the held read settles')
    return async () => { await held.release(); await refreshSettled() }
  }
  const flushFrames = () => page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
  const initialPeers = structuredClone(peers)
  const runRegressions = async () => {
    page.setDefaultTimeout(5000)
    const fresh = async () => {
      groups = [
        { id: 'engineering', name: 'Engineering', allowed_groups: [] },
        { id: 'operations', name: 'Operations', allowed_groups: [] },
        { id: 'services', name: 'Services', allowed_groups: [] },
      ]
      peers = structuredClone(initialPeers); forwards = []
      settings = { subnet: '10.77.0.0/24', endpoint: 'vpn.example.com:51820', persistent_keepalive: 25 }
      revision = appliedRevision = 0; runtimeReady = true; failStatus = false
      failSave = failReload = partialSave = commitAclThenFail = failSettings = loseSettingsResponse = false
      failPeers = false; peerCreateError = ''; failForwardActivation = false; acceptDialog = true; configured = true
      setupCreateStatus = 200; setupCreateError = ''
      mutations.length = 0; reads.length = 0; runtimeErrors.length = 0
      await page.goto(url); await login(); await refreshSettled()
    }
    const newPeer = async (name = 'Regression laptop') => {
      await navigate('Peers'); await page.getByRole('button', { name: 'New peer', exact: true }).click()
      await page.getByRole('dialog').getByLabel('Name', { exact: true }).fill(name)
      await page.getByRole('button', { name: 'Create', exact: true }).click()
    }
    const scenarios = {
      'peer-traffic-directions': async () => {
        const checkOverview = async (upload, download) => {
          const row = page.locator('.mini-peer').filter({ hasText: 'MacBook Pro' })
          assert.equal(await row.getByTitle('Upload from this peer', { exact: true }).innerText(), `↑ ${upload}`)
          assert.equal(await row.getByTitle('Download to this peer', { exact: true }).innerText(), `↓ ${download}`)
        }
        const checkPeer = async (upload, download) => {
          const row = page.getByRole('article', { name: 'Peer MacBook Pro', exact: true })
          const up = row.getByTitle('Upload from this peer', { exact: true }), down = row.getByTitle('Download to this peer', { exact: true })
          assert.equal(await up.locator('span').innerText(), 'Upload')
          assert.equal(await down.locator('span').innerText(), 'Download')
          assert.equal(await up.locator('b').innerText(), upload)
          assert.equal(await down.locator('b').innerText(), download)
        }
        await checkOverview('4.6 MB', '1.8 MB')
        await navigate('Peers'); await checkPeer('4.6 MB', '1.8 MB')
        // A one-way transfer from Mac to server increments hub ingress for Mac
        // and hub egress for server. Mac's upload alone must increase.
        peers[0].received_bytes += 2_000_000; peers[1].sent_bytes += 2_000_000
        const sample = page.waitForResponse(response => new URL(response.url()).pathname === '/api/peers')
        await page.clock.runFor(1001); await (await sample).finished(); await flushFrames()
        await checkPeer('6.6 MB', '1.8 MB')
        await navigate('Overview'); await checkOverview('6.6 MB', '1.8 MB')
        await navigate('Peers')
        peers[0].received_bytes = 0; peers[0].sent_bytes = 3_200_000_000
        await refresh.click(); await refreshSettled(); await checkPeer('0 B', '3.2 GB')
        await page.setViewportSize({ width: 320, height: 844 }); await checkPeer('0 B', '3.2 GB'); await flushFrames(); await noOverflow()
        await screenshot('peer-traffic-mobile'); await page.setViewportSize({ width: 1440, height: 1000 })
      },
      'peer-sort-rename-access': async () => {
        peers = [
          { ...initialPeers[0], id: 'tenth', name: 'Tenth peer', ipv4: '10.77.0.10', enabled: true },
          { ...initialPeers[0], enabled: true },
          { ...initialPeers[1], enabled: true },
        ]
        await refresh.click(); await refreshSettled(); await navigate('Peers')
        assert.deepEqual(await page.locator('.peer-address > span').allTextContents(), ['10.77.0.2', '10.77.0.3', '10.77.0.10'], 'Numeric IP order ignores response order')
        const staleName = await staleRefresh('/api/peers')
        await page.getByLabel('Rename peer MacBook Pro', { exact: true }).click()
        const dialog = page.getByRole('dialog'), input = dialog.getByLabel('Name', { exact: true }), saveName = dialog.getByRole('button', { name: 'Save changes', exact: true })
        assert.ok(await saveName.isDisabled(), 'Unchanged name cannot submit')
        await input.fill('   '); assert.ok(await saveName.isDisabled(), 'Blank name cannot submit')
        await input.fill('Build server'); await saveName.click()
        await dialog.getByRole('alert').filter({ hasText: 'peer name already exists' }).waitFor()
        assert.equal(await input.inputValue(), 'Build server', 'Failed rename retains draft')
        await input.fill('  Work laptop  ')
        const renameAck = holdNext('PUT', '/api/peers/mac')
        await saveName.click(); await renameAck.requested
        assert.ok(await input.isDisabled() && await dialog.getByRole('button', { name: 'Saving…', exact: true }).isDisabled(), 'Rename locks form while saving')
        await page.keyboard.press('Escape'); assert.equal(await dialog.count(), 1, 'Pending rename cannot be dismissed')
        await renameAck.release(); await poll(async () => await dialog.count() === 0, 'Rename completes')
        await staleName(); await page.getByLabel('Rename peer Work laptop', { exact: true }).waitFor()
        assert.equal(peers.find(p => p.id === 'mac').name, 'Work laptop')
        assert.ok(await page.getByLabel('Rename peer Work laptop', { exact: true }).evaluate(button => button === document.activeElement), 'Rename restores focus to its trigger')
        const access = page.getByRole('switch', { name: 'Access for Work laptop', exact: true })
        const staleAccess = await staleRefresh('/api/peers'), accessAck = holdNext('PUT', '/api/peers/mac')
        await access.click(); await accessAck.requested
        assert.ok(await access.isDisabled() && await page.getByLabel('Rename peer Work laptop', { exact: true }).isDisabled() && await page.getByLabel('Group for Work laptop').isDisabled(), 'Access update locks all mutations for that peer')
        assert.ok(await page.getByRole('switch', { name: 'Access for Build server', exact: true }).isEnabled(), 'Other peers remain available')
        const count = mutations.filter(m => m.path === '/api/peers/mac').length
        await access.dispatchEvent('click'); await flushFrames()
        assert.equal(mutations.filter(m => m.path === '/api/peers/mac').length, count, 'Pending access cannot reenter')
        await accessAck.release(); await poll(async () => !(await access.isChecked()), 'Peer disabled after acknowledgement')
        await staleAccess(); assert.ok(!(await access.isChecked()), 'Stale GET cannot undo disable')
        const row = page.getByRole('article', { name: 'Peer Work laptop', exact: true })
        assert.ok((await row.innerText()).includes('Disabled'))
        assert.ok(!(await row.innerText()).includes('Recent handshake'), 'Disabled peer never appears recently connected')
        await screenshot('peer-disabled')
        await access.click(); await poll(async () => await access.isChecked() && await access.isEnabled(), 'Peer restored')
        assert.equal(peers.find(p => p.id === 'mac').ipv4, '10.77.0.2')
        await page.getByLabel('Search peers').fill('Work laptop'); assert.equal(await page.locator('.peer-card').count(), 1)
        await page.getByLabel('Clear search').click()
      },
      'provision-qr-import': async () => {
        await newPeer('Phone'); await page.getByRole('heading', { name: 'Peer ready' }).waitFor()
        for (const width of [1440, 390, 320]) {
          await page.setViewportSize({ width, height: 844 })
          const pixels = await page.getByRole('img', { name: 'WireGuard configuration QR code' }).evaluate(async svg => {
            const size = Math.round(svg.getBoundingClientRect().width * 3)
            const image = new Image()
            image.src = `data:image/svg+xml;base64,${btoa(new XMLSerializer().serializeToString(svg))}`
            await image.decode()
            const canvas = document.createElement('canvas'); canvas.width = canvas.height = size
            const context = canvas.getContext('2d'); context.drawImage(image, 0, 0, size, size)
            return { data: Array.from(context.getImageData(0, 0, size, size).data), size }
          })
          const decoded = jsQR(new Uint8ClampedArray(pixels.data), pixels.size, pixels.size)
          assert.equal(decoded?.data, peerConfig, `QR at ${width}px decodes to the exact multiline WireGuard configuration`)
          await noOverflow(); await screenshot(`provision-qr-${width}`)
        }
        const before = dialogCount; acceptDialog = false
        await page.keyboard.press('Escape'); await flushFrames()
        assert.ok(dialogCount > before, 'Showing the QR code alone does not mark it as imported')
        await page.getByRole('button', { name: 'Done', exact: true }).click()
        assert.equal(dialogCount, before + 1, 'Done explicitly confirms import without another discard prompt')
        assert.equal(await page.getByRole('dialog').count(), 0)
        await page.setViewportSize({ width: 1440, height: 1000 })
        acceptDialog = true
      },
      'forward-create-refresh-before-ack': async () => {
        await navigate('Forwards')
        const refreshRead = holdNext('GET', '/api/setup')
        await refresh.click(); await refreshRead.requested
        await page.getByRole('button', { name: 'New forward', exact: true }).first().click()
        const dialog = page.getByRole('dialog')
        await dialog.getByLabel('Name', { exact: true }).fill('One forward')
        await dialog.getByLabel('Hub port', { exact: true }).fill('8080'); await dialog.getByLabel('Target port', { exact: true }).fill('8000')
        await dialog.getByLabel('Target peer', { exact: true }).selectOption('server')
        await dialog.getByLabel('Engineering', { exact: false }).check()
        const acknowledgement = holdNext('POST', '/api/forwards')
        await dialog.getByRole('button', { name: 'Create', exact: true }).click()
        await acknowledgement.requested
        await refreshRead.release(); await refreshSettled()
        await acknowledgement.release()
        await poll(async () => await dialog.count() === 0, 'Create acknowledgement closes dialog')
        assert.equal(forwards.length, 1)
        assert.equal(await page.locator('.forward-card').count(), 1, 'Refresh and create acknowledgement must not duplicate a forward')
      },
      'forward-edit-loading-focus': async () => {
        forwards = [{ id: 'editable', name: 'Web', protocol: 'tcp', listen_port: 8000, target_port: 8000, target_peer_id: 'server', allowed_group_ids: [] }]
        await navigate('Forwards'); await refresh.click(); await refreshSettled()
        const configuration = holdNext('GET', '/api/config')
        await page.getByLabel('Edit forward Web', { exact: true }).click(); await configuration.requested
        const dialog = page.getByRole('dialog')
        assert.ok(await dialog.evaluate(e => e.contains(document.activeElement)), 'Loading dialog must move keyboard focus inside while fields are disabled')
        await configuration.release()
      },
      'forward-edit': async () => {
        forwards = [{ id: 'editable', name: 'Web', protocol: 'tcp', listen_port: 8000, target_port: 8000, target_peer_id: 'server', allowed_group_ids: [] }]
        await navigate('Forwards'); await refresh.click(); await refreshSettled()
        const old = holdNext('GET', '/api/config'); await refresh.click(); await old.requested
        await page.getByLabel('Edit forward Web', { exact: true }).click()
        const dialog = page.getByRole('dialog')
        await poll(async () => await dialog.getByRole('button', { name: 'Save changes', exact: true }).isEnabled(), 'Forward loaded for edit')
        assert.equal(await dialog.getByLabel('Name', { exact: true }).inputValue(), 'Web')
        assert.equal(await dialog.getByLabel('Hub port', { exact: true }).inputValue(), '8000')
        await dialog.getByText('No groups selected. This forward will block all access.', { exact: true }).waitFor()
        await dialog.getByLabel('Name', { exact: true }).fill('Edited web')
        await dialog.getByLabel('Hub port', { exact: true }).fill('8080'); await dialog.getByLabel('Target port', { exact: true }).fill('8000')
        await dialog.getByLabel('Protocol', { exact: true }).selectOption('udp')
        await dialog.getByLabel('Target peer', { exact: true }).selectOption('mac')
        await dialog.getByLabel('Engineering', { exact: false }).check()
        await screenshot('forward-edit-dialog')
        const held = holdNext('PUT', '/api/forwards/editable')
        await dialog.getByRole('button', { name: 'Save changes', exact: true }).click(); await held.requested
        assert.ok(await dialog.getByLabel('Name', { exact: true }).isDisabled(), 'Editing locked during activation')
        await page.keyboard.press('Escape'); assert.equal(await dialog.count(), 1)
        await held.release(); await poll(async () => await dialog.count() === 0, 'Confirmed update closes dialog')
        await old.release(); await refreshSettled()
        assert.equal(forwards.length, 1, 'Editing preserves forward identity')
        assert.deepEqual(forwards[0], { id: 'editable', name: 'Edited web', protocol: 'udp', listen_port: 8080, target_port: 8000, target_peer_id: 'mac', allowed_group_ids: ['engineering'] })
        await page.getByRole('heading', { name: 'Edited web', exact: true }).waitFor()
        assert.match(await page.locator('.route-visual').innerText(), /10.77.0.1:8080/)
        assert.match(await page.locator('.route-visual').innerText(), /10.77.0.2:8000/)
        await screenshot('forward-edited')
      },
      'forward-edit-conflict': async () => {
        forwards = [{ id: 'editable', name: 'Web', protocol: 'tcp', listen_port: 8000, target_port: 8000, target_peer_id: 'server', allowed_group_ids: ['engineering'] }]
        await navigate('Forwards'); await refresh.click(); await refreshSettled()
        await page.getByLabel('Edit forward Web', { exact: true }).click()
        const dialog = page.getByRole('dialog')
        await poll(async () => await dialog.getByRole('button', { name: 'Save changes', exact: true }).isEnabled(), 'Forward loaded')
        await dialog.getByLabel('Name', { exact: true }).fill('My draft')
        forwards[0].name = 'Other administrator'; revision++; appliedRevision = revision
        await dialog.getByRole('button', { name: 'Save changes', exact: true }).click()
        await dialog.getByText('Configuration changed. Reload and review before saving.', { exact: true }).waitFor()
        assert.equal(await dialog.getByLabel('Name', { exact: true }).inputValue(), 'My draft')
        assert.equal(forwards[0].name, 'Other administrator', 'Stale edits never overwrite current server state')
        assert.ok(await dialog.getByRole('button', { name: 'Save changes', exact: true }).isDisabled())
        await dialog.getByRole('button', { name: 'Reload and discard edits', exact: true }).click()
        await poll(async () => await dialog.getByLabel('Name', { exact: true }).inputValue() === 'Other administrator', 'Reloading reads authoritative state')
        failForwardActivation = true
        await dialog.getByLabel('Name', { exact: true }).fill('Saved but unconfirmed')
        await dialog.getByRole('button', { name: 'Save changes', exact: true }).click()
        await dialog.getByText('Forward saved; runtime activation is unconfirmed. Reload before retrying.', { exact: true }).waitFor()
        assert.equal(await dialog.count(), 1, 'Unconfirmed activation keeps draft visible')
        assert.equal(forwards[0].name, 'Saved but unconfirmed')
      },
      'acl-conflict-revocation': async () => {
        await navigate('Groups')
        await page.getByRole('group', { name: 'New link direction' }).getByRole('button', { name: 'One way', exact: true }).click()
        await connect('engineering', 'operations'); await save({ engineering: ['operations'] })
        await connect('engineering', 'services')
        // Another administrator revokes A→B while our draft adds unrelated A→C.
        groups[0].allowed_groups = []; revision++; appliedRevision = revision
        const before = mutations.filter(m => m.path === '/api/policy').length
        await page.getByRole('button', { name: 'Save', exact: true }).click()
        await page.getByLabel('Policy conflict review').waitFor()
        await screenshot('policy-conflict-review')
        assert.ok(await page.getByRole('button', { name: 'Save', exact: true }).isDisabled())
        assert.deepEqual((await graphAcl()).engineering, ['operations', 'services'], '409 retains complete draft')
        await page.getByRole('button', { name: 'Reapply my edits for review', exact: true }).click()
        await poll(async () => JSON.stringify((await graphAcl()).engineering) === JSON.stringify(['services']), 'Rebase preserves unrelated server revocation')
        assert.equal(mutations.filter(m => m.path === '/api/policy').length, before + 1, 'Review never automatically submits')
        await save({ engineering: ['services'] })
        assert.deepEqual(groups[0].allowed_groups, ['services'], 'Explicit subsequent save never regrants revoked access')
      },
      'acl-own-crud-revision': async () => {
        await navigate('Settings'); await page.getByLabel('Endpoint').fill('changed.example.com:51820')
        await page.getByRole('button', { name: 'Save changes', exact: true }).click()
        await poll(async () => await page.getByRole('button', { name: 'Save changes', exact: true }).isDisabled(), 'Settings saved')
        await navigate('Groups'); await node('engineering').click(); await page.getByRole('switch', { name: 'Intra-group access' }).check()
        await save({ engineering: ['engineering'] })
        assert.equal(await page.getByLabel('Policy conflict review').count(), 0, 'Own settings change refreshes the policy revision without false conflict')
      },
      'acl-conflict-deleted-group': async () => {
        await navigate('Groups'); await connect('engineering', 'services')
        groups = groups.filter(group => group.id !== 'services'); revision++; appliedRevision = revision
        await page.getByRole('button', { name: 'Save', exact: true }).click(); await page.getByLabel('Policy conflict review').waitFor()
        await page.getByRole('button', { name: 'Reapply my edits for review', exact: true }).click()
        await poll(async () => await node('services').count() === 0 && await edge().count() === 0, 'Rebase removes deleted endpoints')
        assert.ok(await page.getByRole('button', { name: 'Save', exact: true }).isDisabled(), 'No dangling policy change can be saved')
      },
      'acl-conflict-discard': async () => {
        await navigate('Groups'); await node('engineering').click(); await page.getByRole('switch', { name: 'Intra-group access' }).check()
        groups[1].allowed_groups = ['services']; revision++; appliedRevision = revision
        await page.getByRole('button', { name: 'Save', exact: true }).click(); await page.getByLabel('Policy conflict review').waitFor()
        await page.getByRole('button', { name: 'Use server policy', exact: true }).click()
        await poll(async () => await page.getByLabel('Policy conflict review').count() === 0, 'Conflict discarded')
        await poll(async () => JSON.stringify(await graphAcl()) === JSON.stringify(fixtureAcl()), 'Server policy adopted without draft')
        assert.ok(await page.getByRole('button', { name: 'Save', exact: true }).isDisabled())
      },
      'acl-activation-pending': async () => {
        await navigate('Groups'); await node('engineering').click(); await page.getByRole('switch', { name: 'Intra-group access' }).check()
        failSave = true; runtimeReady = false
        await page.getByRole('button', { name: 'Save', exact: true }).click(); await page.getByRole('button', { name: 'Reload policy', exact: true }).waitFor()
        assert.ok(await page.getByRole('switch', { name: 'Intra-group access' }).isDisabled(), 'Successful config read cannot unlock unready runtime')
        runtimeReady = true; revision++; appliedRevision = revision - 1
        await page.getByRole('button', { name: 'Reload policy', exact: true }).click(); await poll(async () => await page.getByRole('button', { name: 'Reload policy', exact: true }).isEnabled(), 'Reload attempt settled')
        assert.ok(await page.getByRole('switch', { name: 'Intra-group access' }).isDisabled(), 'Lagging installed revision remains locked')
        appliedRevision = revision; failSave = false
        await page.getByRole('button', { name: 'Reload policy', exact: true }).click(); await poll(async () => await page.getByRole('switch', { name: 'Intra-group access' }).isEnabled(), 'Confirmed activation unlocks')
      },
      'traffic-sampling': async () => {
        await navigate('Overview'); await page.getByText('Runtime ready', { exact: true }).waitFor()
        await page.clock.pauseAt(await page.evaluate(() => Date.now()) + 1000)
        const rate = page.locator('.metric-card').filter({ hasText: 'Current rate' }).locator('.metric-value')
        const transferred = page.locator('.metric-card').filter({ hasText: 'Transferred' }).locator('.metric-value')
        const feed = page.getByLabel('Live traffic status', { exact: true })
        const settle = () => page.evaluate(() => new Promise(resolve => queueMicrotask(resolve)))
        const tick = async (milliseconds = 1000) => {
          const response = page.waitForResponse(r => new URL(r.url()).pathname === '/api/peers')
          await page.clock.runFor(milliseconds); await (await response).finished(); await settle()
        }
        assert.equal(await transferred.innerText(), '92.2 MB', 'Traffic is counted once')
        await tick(); assert.equal(await rate.innerText(), '0 B/s')
        peers[0].received_bytes += 500_000
        await tick(); assert.equal(await rate.innerText(), '500 KB/s', 'One-second updates count each transfer once')
        assert.equal(await feed.innerText(), '1 s refresh')
        assert.equal(await transferred.innerText(), '92.7 MB')
        // Slow successful requests use elapsed time and do not wait another interval.
        const delayed = holdNext('GET', '/api/peers')
        peers[0].received_bytes += 500_000
        await page.clock.runFor(1000); await delayed.requested
        await page.clock.runFor(1000); await delayed.release(); await settle()
        assert.equal(await rate.innerText(), '250 KB/s', 'Latency uses the actual two-second interval')
        await tick()
        peers[0].received_bytes = 0; await tick()
        assert.equal(await rate.innerText(), '0 B/s', 'A reset peer does not interrupt other peers')
        peers[0].received_bytes = 500_000; await tick(); assert.equal(await rate.innerText(), '500 KB/s')
        peers.push({ ...peers[0], id: 'traffic-new', received_bytes: 1_000_000_000 })
        await tick(); assert.equal(await rate.innerText(), '0 B/s', 'A new peer contributes no historical spike')
        peers.pop(); await tick(); assert.equal(await rate.innerText(), '0 B/s', 'Peer removal preserves sampling')
        // Runtime health is independent of traffic delivery.
        failStatus = true
        await tick(); await tick(); await tick(); await tick(); await tick()
        assert.equal(await rate.innerText(), '0 B/s'); assert.equal(await feed.innerText(), '1 s refresh')
        failStatus = false
        // A transient traffic failure preserves the last known reading and recovers.
        peers[0].received_bytes += 500_000; await tick()
        const last = await rate.innerText()
        failPeers = true; await tick()
        assert.equal(await feed.innerText(), 'Reconnecting…'); assert.equal(await rate.innerText(), last)
        failPeers = false; await tick()
        assert.equal(await feed.innerText(), '1 s refresh')
        assert.equal(await rate.innerText(), '0 B/s')
        // Hidden intervals retain history, but never turn background bytes into a spike.
        await page.evaluate(() => { Object.defineProperty(document, 'hidden', { configurable: true, value: true }); document.dispatchEvent(new Event('visibilitychange')) })
        assert.equal(await feed.innerText(), 'Paused')
        const count = reads.filter(path => path === '/api/peers').length
        peers[0].received_bytes += 50_000_000; await page.clock.runFor(60000)
        assert.equal(reads.filter(path => path === '/api/peers').length, count)
        const foreground = page.waitForResponse(r => new URL(r.url()).pathname === '/api/peers')
        await page.evaluate(() => { delete document.hidden; document.dispatchEvent(new Event('visibilitychange')) })
        await (await foreground).finished(); await settle()
        assert.equal(await rate.innerText(), '—', 'Foreground establishes a fresh baseline')
        await tick(); assert.equal(await rate.innerText(), '0 B/s')
        await screenshot('traffic-live')
        // The timeline ages out old points even when requests are paused.
        await page.evaluate(() => { Object.defineProperty(document, 'hidden', { configurable: true, value: true }); document.dispatchEvent(new Event('visibilitychange')) })
        await page.clock.runFor(300001); await settle()
        assert.equal(await page.locator('.traffic-point').count(), 0, 'Only the last five minutes remain visible')
        await page.evaluate(() => { delete document.hidden })
        await page.getByRole('button', { name: 'Administrator Sign out' }).click()
        await login(); await refreshSettled(); await settle()
        assert.equal(await rate.innerText(), '—', 'New sessions do not inherit rate')
        assert.equal(await page.locator('.traffic-point').count(), 0, 'New sessions clear history')
        await page.clock.resume()
      },
      'traffic-lifecycle': async () => {
        await page.getByText('Runtime ready', { exact: true }).waitFor()
        await page.clock.pauseAt(await page.evaluate(() => Date.now()) + 1000)
        const feed = page.getByLabel('Live traffic status', { exact: true })
        const settle = () => page.evaluate(() => new Promise(resolve => queueMicrotask(resolve)))
        const count = () => reads.filter(path => path === '/api/peers').length
        const hung = holdNext('GET', '/api/peers')
        await page.evaluate(() => window.dispatchEvent(new Event('focus'))); await hung.requested
        const before = count()
        await page.clock.runFor(2999); assert.equal(count(), before, 'One in-flight request per feed')
        await page.clock.runFor(1); await settle()
        assert.equal(await feed.innerText(), 'Reconnecting…', 'Hung request expires in three seconds')
        peers[0].received_bytes += 1_000_000
        const retry = page.waitForResponse(r => new URL(r.url()).pathname === '/api/peers')
        await page.clock.runFor(1000); await (await retry).finished(); await settle()
        assert.equal(await feed.innerText(), '1 s refresh', 'A hung request cannot stop future updates')
        // Release the canceled request without waiting for an aborted response.
        for (const release of pendingReleases) release(); pendingReleases.clear()
        await settle()
        const visible = holdNext('GET', '/api/peers')
        await page.clock.runFor(1000); await visible.requested
        await page.evaluate(() => { Object.defineProperty(document, 'hidden', { configurable: true, value: true }); document.dispatchEvent(new Event('visibilitychange')) })
        assert.equal(await feed.innerText(), 'Paused')
        const resumed = page.waitForResponse(r => new URL(r.url()).pathname === '/api/peers')
        await page.evaluate(() => { delete document.hidden; document.dispatchEvent(new Event('visibilitychange')) })
        await (await resumed).finished(); await settle()
        assert.equal(await feed.innerText(), '1 s refresh', 'Foreground resumes before the old request settles')
        for (const release of pendingReleases) release(); pendingReleases.clear()
        const focused = page.waitForResponse(r => new URL(r.url()).pathname === '/api/peers')
        await page.evaluate(() => window.dispatchEvent(new Event('focus')))
        await (await focused).finished(); await settle()
        await page.evaluate(() => { Object.defineProperty(navigator, 'onLine', { configurable: true, value: false }); window.dispatchEvent(new Event('offline')) })
        const offlineCount = count(); await page.clock.runFor(10000)
        assert.equal(count(), offlineCount); assert.equal(await feed.innerText(), 'Reconnecting…')
        const online = page.waitForResponse(r => new URL(r.url()).pathname === '/api/peers')
        await page.evaluate(() => { delete navigator.onLine; window.dispatchEvent(new Event('online')) })
        await (await online).finished(); await settle()
        assert.equal(await feed.innerText(), '1 s refresh', 'Online wakes polling immediately')
        await page.clock.resume()
      },
      'runtime-polling': async () => {
        await page.getByText('Runtime ready', { exact: true }).waitFor()
        await page.clock.pauseAt(await page.evaluate(() => Date.now()) + 1000)
        const statusReads = () => reads.filter(path => path === '/api/status').length
        const settle = () => page.evaluate(() => new Promise(resolve => queueMicrotask(resolve)))
        let before = statusReads()
        await page.clock.runFor(5000); await poll(() => statusReads() > before, 'Visible page polls status'); await settle()
        await page.evaluate(() => { Object.defineProperty(document, 'hidden', { configurable: true, value: true }); document.dispatchEvent(new Event('visibilitychange')) })
        before = statusReads(); await page.clock.runFor(60000)
        assert.equal(statusReads(), before, 'Background page pauses status polling')
        const resumed = page.waitForResponse(r => new URL(r.url()).pathname === '/api/status')
        await page.evaluate(() => { delete document.hidden; document.dispatchEvent(new Event('visibilitychange')) })
        await (await resumed).finished(); await settle()
        failStatus = true
        const failed = page.waitForResponse(r => new URL(r.url()).pathname === '/api/status')
        await page.clock.runFor(5000); await (await failed).finished(); await settle()
        await page.getByText('Status unavailable', { exact: true }).first().waitFor()
        before = statusReads(); await page.clock.runFor(4999); assert.equal(statusReads(), before, 'Status retries after five seconds')
        const recovery = page.waitForResponse(r => new URL(r.url()).pathname === '/api/status')
        failStatus = false; await page.clock.runFor(1); await (await recovery).finished(); await settle()
        await page.getByText('Runtime ready', { exact: true }).waitFor()
        await page.clock.resume()
      },
      'acl-mid-batch-get': async () => {
        await navigate('Groups'); await node('engineering').click()
        await page.getByRole('switch', { name: 'Intra-group access' }).check(); await save({ engineering: ['engineering'] })
        await page.getByRole('switch', { name: 'Intra-group access' }).uncheck()
        await connect('engineering', 'operations'); await poll(async () => await edge().count() === 1, 'Two-group batch draft exists')
        const commit = holdAclCommit('batch'), ack = holdNext('PUT', '/api/policy')
        await page.getByRole('button', { name: 'Save', exact: true }).click(); await commit.requested
        assert.deepEqual(fixtureAcl(), { engineering: ['engineering'], operations: [], services: [] }, 'Whole policy remains old before commit')
        const old = holdNext('GET', '/api/config')
        await refresh.click(); await old.requested
        await commit.release(); await ack.requested
        assert.deepEqual(fixtureAcl(), { engineering: ['operations'], operations: ['engineering'], services: [] }, 'Both groups change atomically')
        await old.release(); await refreshSettled(); await flushFrames()
        assert.ok(await page.getByRole('button', { name: 'Saving', exact: true }).isDisabled())
        await ack.release()
        await poll(async () => await page.getByRole('button', { name: 'Saving', exact: true }).count() === 0, 'Batch settles')
        assert.equal(await page.getByRole('switch', { name: 'Intra-group access' }).isChecked(), false)
        await connect('engineering', 'services'); await save({ engineering: ['operations', 'services'], services: ['engineering'] })
        assert.ok(!groups[0].allowed_groups.includes('engineering'), 'Following save cannot regrant revoked self-access')
      },
      'acl-navigation': async () => {
        const failures = []
        const check = (value, message) => { if (!value) failures.push(message) }
        await navigate('Groups'); await node('engineering').click()
        await page.getByRole('switch', { name: 'Intra-group access' }).check()
        const old = holdNext('PUT', '/api/policy')
        await page.getByRole('button', { name: 'Save', exact: true }).click(); await old.requested
        assert.deepEqual(groups[0].allowed_groups, ['engineering'], 'Old grant committed, acknowledgement held')
        {
          await navigate('Overview'); await navigate('Groups')
          await refresh.click(); await refreshSettled(); await node('engineering').click()
          const toggle = page.getByRole('switch', { name: 'Intra-group access' })
          const locked = await toggle.isDisabled()
          check(locked, 'Remounted Groups must retain the pending ACL write lock')
          if (locked) {
            const count = mutations.length
            await toggle.dispatchEvent('click'); await flushFrames()
            check(mutations.length === count, 'Pending same-policy write rejects reentry')
            await old.release()
            await poll(async () => await toggle.isEnabled(), 'Original ACL save settles across navigation')
            await toggle.uncheck(); await save({ engineering: [] })
          } else {
            // Continue despite the missing lock to expose the security consequence:
            // a new confirmed revoke is overwritten by the first write's old reply.
            await toggle.uncheck(); await save({ engineering: [] })
            await old.release(); await flushFrames()
            console.log(`EVIDENCE acl-navigation: after revoke + old response server=${JSON.stringify(fixtureAcl())}, UI=${JSON.stringify(await graphAcl())}`)
            check(!(await toggle.isChecked()), 'Old PUT response must not restore revoked self-access in UI')
          }
          await page.getByRole('group', { name: 'New link direction' }).getByRole('button', { name: 'Both ways', exact: true }).click()
          await connect('engineering', 'operations'); await poll(async () => await edge().count() === 1, 'Subsequent link draft exists')
          const written = page.waitForResponse(r => r.request().method() === 'PUT' && new URL(r.url()).pathname === '/api/policy')
          await page.getByRole('button', { name: 'Save', exact: true }).click(); await (await written).finished()
          await poll(async () => await page.getByRole('button', { name: 'Save', exact: true }).isDisabled(), 'Follow-up save settles')
          console.log(`EVIDENCE acl-navigation: subsequent A↔B save server=${JSON.stringify(fixtureAcl())}`)
          check(!groups[0].allowed_groups.includes('engineering'), 'Subsequent unrelated link save must not regrant revoked self-access')
          assert.deepEqual(failures, [], 'Cross-page ACL write ownership and stale-response protection')
        }
      },
      'settings-recovery': async () => {
        await navigate('Settings')
        loseSettingsResponse = true
        await page.getByLabel('Endpoint', { exact: true }).fill('committed.example.com:51820')
        const failed = page.waitForEvent('requestfailed', { predicate: r => new URL(r.url()).pathname === '/api/settings' })
        await page.getByRole('button', { name: 'Save changes', exact: true }).click(); await failed
        await page.getByRole('alert').filter({ hasText: 'Refresh' }).waitFor()
        assert.equal(settings.endpoint, 'committed.example.com:51820', 'Fixture committed before acknowledgement loss')
        loseSettingsResponse = false
        await refresh.click(); await refreshSettled(); await navigate('Overview')
        const overview = await page.locator('.hub-summary').innerText()
        await navigate('Settings')
        const actual = await page.getByLabel('Endpoint', { exact: true }).inputValue()
        console.log(`EVIDENCE settings-recovery: server=${settings.endpoint}, reentered form=${actual}, Overview=${overview.replace(/\n/g, ' | ')}, setup GETs=${reads.filter(p => p === '/api/setup').length}`)
        assert.equal(actual, settings.endpoint, 'Refresh + reenter must recover Settings committed before lost response')
        assert.ok(overview.includes(settings.endpoint), 'Overview must show recovered authoritative defaults')
      },
      'acl-uncertain-navigation': async () => {
        await navigate('Groups'); await node('engineering').click()
        await page.getByRole('switch', { name: 'Intra-group access' }).check()
        commitAclThenFail = true; failReload = true
        await page.getByRole('button', { name: 'Save', exact: true }).click()
        await page.getByRole('button', { name: 'Reload policy', exact: true }).waitFor()
        assert.deepEqual(groups[0].allowed_groups, ['engineering'], 'Unacknowledged grant really committed')
        await navigate('Overview'); await navigate('Groups'); await node('engineering').click()
        assert.ok(await page.getByRole('switch', { name: 'Intra-group access' }).isDisabled(), 'Uncertainty keeps editing locked across navigation')
        assert.ok(await page.getByRole('button', { name: 'New group', exact: true }).isDisabled())
        const count = mutations.length
        await page.getByRole('button', { name: 'Save', exact: true }).dispatchEvent('click'); await flushFrames()
        assert.equal(mutations.length, count, 'Uncertain policy rejects reentrant writes')
        commitAclThenFail = false; failReload = false
        await page.getByRole('button', { name: 'Reload policy', exact: true }).click()
        await poll(async () => await page.getByRole('switch', { name: 'Intra-group access' }).isEnabled(), 'Successful reconciliation unlocks remounted policy')
        assert.ok(await page.getByRole('switch', { name: 'Intra-group access' }).isChecked(), 'Recovery adopts committed server ACL')
      },
      'acl-session': async () => {
        await navigate('Groups'); await node('engineering').click()
        await page.getByRole('switch', { name: 'Intra-group access' }).check()
        const old = holdNext('PUT', '/api/policy')
        await page.getByRole('button', { name: 'Save', exact: true }).click(); await old.requested
        await page.getByRole('button', { name: 'Administrator Sign out' }).click()
        await page.getByLabel('Access token').waitFor(); await login(); await refreshSettled()
        await navigate('Groups'); await node('engineering').click()
        await page.getByRole('switch', { name: 'Intra-group access' }).uncheck()
        const current = holdNext('PUT', '/api/policy')
        await page.getByRole('button', { name: 'Save', exact: true }).click(); await current.requested
        await old.release(); await flushFrames()
        assert.ok(await page.getByRole('button', { name: 'Saving', exact: true }).isDisabled(), 'Old-session ACL response cannot unlock the new save')
        assert.ok(await page.getByRole('switch', { name: 'Intra-group access' }).isDisabled())
        assert.equal(await page.getByText('Policy saved', { exact: true }).count(), 0, 'No old-session success toast')
        assert.deepEqual(groups[0].allowed_groups, [])
        await current.release()
        await poll(async () => await page.getByRole('switch', { name: 'Intra-group access' }).isEnabled(), 'New-session save settles independently')
        assert.equal(await page.getByRole('switch', { name: 'Intra-group access' }).isChecked(), false)
      },
      'settings-draft-refresh': async () => {
        await navigate('Settings')
        await page.getByLabel('Endpoint', { exact: true }).fill('draft.example.com:51820')
        settings = { ...settings, endpoint: 'external.example.com:51820', persistent_keepalive: 30 }
        await refresh.click(); await refreshSettled(); await flushFrames()
        assert.equal(await page.getByLabel('Endpoint', { exact: true }).inputValue(), 'draft.example.com:51820', 'Authoritative refresh does not erase endpoint draft')
        assert.equal(await page.getByLabel('Keepalive', { exact: false }).inputValue(), '25', 'Refresh keeps the complete editing draft')
        await page.getByRole('button', { name: 'Save changes', exact: true }).click()
        await page.getByText('Settings saved', { exact: true }).waitFor()
        assert.equal(settings.endpoint, 'draft.example.com:51820', 'Preserved draft can still be saved')
        loseSettingsResponse = true
        await page.getByLabel('Endpoint', { exact: true }).fill('unacknowledged.example.com:51820')
        const failed = page.waitForEvent('requestfailed', { predicate: r => new URL(r.url()).pathname === '/api/settings' })
        await page.getByRole('button', { name: 'Save changes', exact: true }).click(); await failed
        await page.getByRole('alert').filter({ hasText: 'Refresh' }).waitFor()
        loseSettingsResponse = false
        await page.getByLabel('Endpoint', { exact: true }).fill('next-draft.example.com:51820')
        await refresh.click(); await refreshSettled(); await flushFrames()
        assert.equal(await page.getByLabel('Endpoint', { exact: true }).inputValue(), 'next-draft.example.com:51820', 'A failed acknowledgement must not mark the next draft as a confirmed save')
      },
      'settings-old-get': async () => {
        await navigate('Settings'); await refreshSettled()
        const old = holdNext('GET', '/api/setup')
        const before = reads.filter(p => p === '/api/setup').length
        await refresh.click()
        // A refresh with no setup GET settles immediately on the baseline; do
        // not hang awaiting a nonexistent request or let it hide other gates.
        await poll(async () => reads.filter(p => p === '/api/setup').length > before || await refresh.isEnabled(), 'Refresh either requests setup or settles')
        if (reads.filter(p => p === '/api/setup').length === before) {
          heldResponses.delete('GET /api/setup')
          assert.fail('Refresh must read authoritative /api/setup before old-GET/new-PUT protection can be exercised')
        }
        await old.requested
        await page.getByLabel('Endpoint', { exact: true }).fill('new-put.example.com:51820')
        await page.getByRole('button', { name: 'Save changes', exact: true }).click()
        await page.getByText('Settings saved', { exact: true }).waitFor()
        await old.release(); await refreshSettled(); await flushFrames()
        assert.equal(await page.getByLabel('Endpoint', { exact: true }).inputValue(), settings.endpoint, 'Old setup GET cannot overwrite confirmed Settings PUT')
        await navigate('Overview'); assert.ok((await page.locator('.hub-summary').innerText()).includes(settings.endpoint))
      },
      ...Object.fromEntries(['escape', 'close', 'backdrop'].map(action => [`provision-${action}`, async () => {
        await newPeer(); await page.getByRole('heading', { name: 'Peer ready' }).waitFor()
        const close = async () => {
          if (action === 'escape') await page.keyboard.press('Escape')
          else if (action === 'close') await page.getByLabel('Close dialog', { exact: true }).click()
          else await page.locator('.modal-backdrop').click({ position: { x: 5, y: 5 } })
          await flushFrames()
        }
        const before = dialogCount; acceptDialog = false
        await close()
        assert.equal(await page.getByRole('heading', { name: 'Peer ready' }).count(), 1, `Unsaved one-time config: cancelling ${action} dismissal must retain it`)
        assert.ok(dialogCount > before, 'Unsaved close requires explicit discard confirmation')
        assert.match(await page.locator('.config-details pre').textContent(), /PrivateKey = fixture-only/, 'Cancel retains original config')
        acceptDialog = true; await close()
        assert.equal(await page.getByRole('heading', { name: 'Peer ready' }).count(), 0, 'Explicit confirmed discard closes dialog')
        assert.equal(peers.length, 3, 'Discard only dismisses config; peer still exists')
      }])),
      ...Object.fromEntries([false, true].map(signOut => [`provision-late-copy${signOut ? '-session' : ''}`, async () => {
        await page.evaluate(() => {
          Object.defineProperty(navigator.clipboard, 'writeText', { configurable: true, value: () => new Promise(resolve => {
            window.__clipboardRequested = true; window.__releaseClipboard = resolve
          }) })
        })
        await newPeer('Configuration A'); await page.getByRole('heading', { name: 'Peer ready' }).waitFor()
        await page.getByRole('button', { name: 'Copy', exact: true }).click()
        await page.waitForFunction(() => window.__clipboardRequested === true)
        // Explicit discard is allowed, but the old copy completion must not
        // transfer its retained status to a different configuration/session.
        await page.keyboard.press('Escape'); await poll(async () => await page.getByRole('heading', { name: 'Peer ready' }).count() === 0, 'A explicitly discarded')
        if (signOut) {
          await page.getByRole('button', { name: 'Administrator Sign out' }).click()
          await page.getByLabel('Access token').waitFor(); await login(); await refreshSettled()
        }
        await newPeer('Configuration B'); await page.getByRole('heading', { name: 'Peer ready' }).waitFor()
        await page.evaluate(() => window.__releaseClipboard()); await flushFrames()
        const before = dialogCount; acceptDialog = false
        await page.keyboard.press('Escape'); await flushFrames()
        const retained = await page.getByRole('heading', { name: 'Peer ready' }).count() === 1
        console.log(`EVIDENCE provision-late-copy${signOut ? '-session' : ''}: B close confirmation count=${dialogCount - before}, B remains=${retained}`)
        assert.ok(dialogCount > before, 'A clipboard completion must not suppress B discard confirmation')
        assert.ok(retained, 'Cancelling B discard keeps its unsaved configuration')
        assert.equal(await page.getByRole('dialog').getByText('Configuration B', { exact: true }).count(), 1)
        acceptDialog = true; await page.keyboard.press('Escape'); await flushFrames()
        assert.equal(await page.getByRole('heading', { name: 'Peer ready' }).count(), 0, 'Only explicit accepted discard closes B')
      }])),
      'peer-pool-error': async () => {
        peerCreateError = 'address pool exhausted'
        await newPeer(); await page.getByRole('dialog').getByRole('alert').waitFor()
        const actual = await page.getByRole('dialog').getByRole('alert').innerText()
        console.log(`EVIDENCE peer-pool-error: backend 409 text/plain=${peerCreateError}, UI=${actual}`)
        assert.match(actual, /address pool exhausted/i, 'Pool exhaustion must not be mislabeled as duplicate peer name')
        assert.doesNotMatch(actual, /name already exists/i)
        assert.equal(peers.length, 2, 'Failed POST creates no peer')
      },
      ...Object.fromEntries(['peer conflict', 'setup required', 'Peer name already exists.'].map((detail, index) => [`peer-conflict-${index}`, async () => {
        peerCreateError = detail; await newPeer(); await page.getByRole('dialog').getByRole('alert').waitFor()
        assert.equal(await page.getByRole('dialog').getByRole('alert').innerText(), detail, 'Known plain-text conflict detail is preserved without guessing from 409')
        assert.equal(peers.length, 2)
      }])),
    }
    const failures = []
    for (const selected of requestedScenarios) assert.ok(selected in scenarios, `Unknown scenario: ${selected}`)
    for (const [name, scenario] of Object.entries(scenarios).filter(([name]) => !requestedScenarios.length || requestedScenarios.includes(name))) {
      try {
        await fresh(); await scenario()
        assert.deepEqual(runtimeErrors, [], 'No runtime exceptions')
        assert.equal(heldResponses.size, 0, 'All barriers exercised')
        assert.equal(heldAclCommits.size, 0, 'All pre-commit barriers exercised')
        console.log(`PASS regression: ${name}`)
      } catch (error) {
        failures.push(name); console.error(`FAIL regression: ${name}\n${error.stack ?? error}`)
        await screenshot(`regression-${name}-failure`)
        heldResponses.clear()
        heldAclCommits.clear()
      } finally {
        // Do not strand a routed request if an earlier assertion failed. The
        // next goto destroys that UI session before any fixture reset occurs.
        for (const release of pendingReleases) release()
        pendingReleases.clear()
      }
    }
    assert.deepEqual(failures, [], `Remaining UI regression gates failed: ${failures.join(', ')}`)
  }
  const runCore = async () => {
    await page.goto(url); await english(); await screenshot('login')
    await page.getByLabel('Access token').fill('wrong-token'); await page.getByRole('button', { name: 'Connect', exact: true }).click(); await page.getByRole('alert').waitFor(); assert.equal(await page.getByRole('alert').innerText(), 'unauthorized'); await english()
    await login(); await english(); await noOverflow(); await screenshot('overview')
    await navigate('Groups'); await node('engineering').waitFor(); await page.waitForTimeout(100); await screenshot('groups'); await english()
    await node('engineering').click(); await page.getByLabel('Close group details').click()
    await poll(async () => await page.getByLabel('Close group details').count() === 0, 'Group details stay closed after X')
    await poll(async () => !(await node('engineering').getAttribute('class')).includes('selected'), 'Closing details clears node selection'); assert.equal(await page.getByLabel('Close group details').count(), 0)
    await node('services').focus(); await page.keyboard.press('Enter'); await page.getByLabel('Close group details').waitFor()
    await page.keyboard.press('Escape'); await poll(async () => await page.getByLabel('Close group details').count() === 0, 'Escape clears group details')
    await page.locator('.detail-group-list').getByRole('button', { name: 'Operations' }).click(); await page.getByLabel('Close group details').click()
    await poll(async () => await page.getByLabel('Close group details').count() === 0, 'Details selected from the list also close')
    // A drag from the source permits initiation in only that direction.
    await page.getByRole('group', { name: 'New link direction' }).getByRole('button', { name: 'One way', exact: true }).click()
    await connect('engineering', 'operations'); await poll(async () => await edge().count() === 1, 'One-way drag creates an edge')
    assert.match(await edge().getAttribute('aria-label'), /^Engineering → Operations$/)
    await save({ engineering: ['operations'] }, { checkToast: true }); assert.deepEqual(groups[0].allowed_groups, ['operations']); assert.deepEqual(groups[1].allowed_groups, [])
    // Duplicate and self gestures never create a second edge or permission.
    await connect('engineering', 'operations'); await connect('engineering', 'engineering'); assert.equal(await edge().count(), 1)
    assert.ok(await page.getByRole('button', { name: 'Save', exact: true }).isDisabled())
    // Reverse initiation upgrades a one-way link to a single bidirectional edge.
    await connect('operations', 'engineering'); await poll(async () => /↔/.test(await edge().getAttribute('aria-label')), 'Reverse gesture creates bidirectional access')
    await save({ operations: ['engineering'] }); assert.deepEqual(groups[1].allowed_groups, ['engineering']); assert.equal(await edge().count(), 1)
    // Live nearest-side handles rematch as a group crosses its connected neighbor.
    await node('engineering').click()
    const before = await node('engineering').getAttribute('style'), previousPath = await edge().locator('.react-flow__edge-path').getAttribute('d')
    const box = await node('engineering').boundingBox()
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2); await page.mouse.down(); await page.mouse.move(box.x + 180, box.y + 180, { steps: 20 }); await page.mouse.up()
    assert.notEqual(await node('engineering').getAttribute('style'), before)
    assert.notEqual(await edge().locator('.react-flow__edge-path').getAttribute('d'), previousPath)
    assert.ok(await page.getByRole('button', { name: 'Save', exact: true }).isDisabled(), 'Moving nodes must not mutate ACLs')
    const layout = await page.evaluate(() => JSON.parse(localStorage.getItem('wirehub.group-layout.v1')))
    assert.ok(Number.isFinite(layout.engineering.x))
    await navigate('Overview'); await navigate('Groups')
    await poll(async () => { const style = await node('engineering').getAttribute('style'); const x = /translate\(([-\d.]+)px/.exec(style)?.[1]; return Math.abs(Number(x) - layout.engineering.x) < .01 }, 'Layout survives page navigation')
    // Edge inspector changes direction, and keyboard deletion removes its rules.
    await edge().focus(); await page.keyboard.press('Enter'); await page.getByRole('heading', { name: 'Access direction' }).waitFor()
    await page.getByRole('button', { name: 'Reverse', exact: true }).click(); await save({ engineering: [] })
    assert.deepEqual(groups[0].allowed_groups, []); assert.deepEqual(groups[1].allowed_groups, ['engineering'])
    await edge().focus(); await page.keyboard.press('Delete', { delay: 50 }); await poll(async () => await edge().count() === 0, 'Delete disconnects selected edge'); await save({ operations: [] })
    assert.deepEqual(groups[1].allowed_groups, [])
    // Explicit self-access is separate from graph connections.
    await node('engineering').click(); await page.getByRole('switch', { name: 'Intra-group access' }).check(); await save({ engineering: ['engineering'] })
    assert.deepEqual(groups[0].allowed_groups, ['engineering']); assert.equal(await edge().count(), 0)
    await page.getByRole('switch', { name: 'Intra-group access' }).uncheck(); await page.getByRole('button', { name: 'Discard changes' }).click()
    assert.ok(await page.getByRole('switch', { name: 'Intra-group access' }).isChecked())
    // Regression: a refresh started with permission=true must not restore it after a confirmed revoke.
    await refreshSettled()
    const oldAcl = holdNext('GET', '/api/config')
    await refresh.click(); await oldAcl.requested
    assert.ok(await refresh.isDisabled(), 'Refresh remains busy while its response is held')
    await page.getByRole('switch', { name: 'Intra-group access' }).uncheck(); await save({ engineering: [] })
    assert.deepEqual(groups[0].allowed_groups, [], 'Server confirmed ACL revocation')
    assert.equal(await page.getByRole('switch', { name: 'Intra-group access' }).isChecked(), false)
    await oldAcl.release(); await refreshSettled(); await screenshot('race-acl-after-old-get')
    assert.deepEqual(groups[0].allowed_groups, [], 'Delayed GET did not change the server')
    assert.equal(await page.getByRole('switch', { name: 'Intra-group access' }).isChecked(), false, 'Delayed pre-mutation GET must not restore revoked ACL access')
    await screenshot('race-acl-revoked')
    console.log('PASS: delayed old GET cannot overwrite confirmed ACL revocation; server=[], UI=off, refresh settled')
    await page.getByRole('switch', { name: 'Intra-group access' }).check(); await save({ engineering: ['engineering'] }, { expireToast: true })
    console.log('PASS: ACL save confirmed by its PUT response, server ACL, and clean persistent graph after the transient toast expires; held PUT locks editing')
    await page.getByRole('button', { name: 'Auto layout' }).click(); await page.waitForTimeout(150)
    // A partial two-group save reloads the authoritative server state.
    await page.getByRole('group', { name: 'New link direction' }).getByRole('button', { name: 'Both ways', exact: true }).click()
    await connect('engineering', 'operations'); await poll(async () => await edge().count() === 1, 'Connection after auto layout'); partialSave = true
    await page.getByRole('button', { name: 'Save', exact: true }).click(); await page.getByRole('alert').filter({ hasText: 'Server policy reloaded' }).waitFor()
    assert.deepEqual(groups[0].allowed_groups, ['engineering']); assert.deepEqual(groups[1].allowed_groups, [])
    assert.match(await edge().getAttribute('aria-label'), /↔/); partialSave = false
    await save({ engineering: ['engineering', 'operations'], operations: ['engineering'] })
    await edge().click(); await page.getByRole('button', { name: 'One way', exact: true }).last().click(); await save({ operations: [] })
    // Every parallel PUT commits, but runtime acknowledgement fails for all of them.
    // Recovery must replace the draft without allowing an earlier full load to win.
    const releaseUnconfirmedAclRead = await staleRefresh('/api/config')
    await node('engineering').click(); await page.getByRole('switch', { name: 'Intra-group access' }).uncheck()
    await node('operations').click(); await page.getByRole('switch', { name: 'Intra-group access' }).check()
    const failedAclWrites = [holdNext('PUT', '/api/policy')]
    const recoveredAcl = holdNext('GET', '/api/config')
    const failedAclResponses = [page.waitForResponse(r => r.request().method() === 'PUT' && new URL(r.url()).pathname === '/api/policy')]
    commitAclThenFail = true
    await page.getByRole('button', { name: 'Save', exact: true }).click()
    await Promise.all(failedAclWrites.map(h => h.requested))
    const committedAcl = { engineering: ['operations'], operations: ['operations'], services: [] }
    assert.deepEqual(fixtureAcl(), committedAcl, 'Both writes committed before their 503 responses')
    await failedAclWrites[0].release(); await recoveredAcl.requested
    for (const response of await Promise.all(failedAclResponses)) assert.equal(response.status(), 503, 'Every committed ACL PUT returns 503')
    commitAclThenFail = false
    await recoveredAcl.release(); await page.getByRole('alert').filter({ hasText: 'active server policy matches' }).waitFor()
    assert.deepEqual(await graphAcl(), committedAcl, 'Recovery GET displays the committed ACL after all PUTs failed')
    await releaseUnconfirmedAclRead(); await flushFrames()
    assert.deepEqual(await graphAcl(), committedAcl, 'Old GET cannot overwrite the recovered policy')
    assert.ok(await page.getByRole('button', { name: 'Save', exact: true }).isDisabled(), 'Recovered policy remains clean after old GET settles')
    // Restore through real UI writes so the following existing recovery case stays independent.
    await node('engineering').click(); await page.getByRole('switch', { name: 'Intra-group access' }).check()
    await node('operations').click(); await page.getByRole('switch', { name: 'Intra-group access' }).uncheck()
    await save({ engineering: ['engineering', 'operations'], operations: [] })
    console.log('PASS: one atomic ACL batch commits then returns 503; recovery GET wins over delayed pre-write GET')
    // Unconfirmed saves lock editing until a successful reload.
    await connect('operations', 'engineering'); failSave = true; failReload = true
    await page.getByRole('button', { name: 'Save', exact: true }).click(); await page.getByRole('button', { name: 'Reload policy' }).waitFor()
    assert.ok(await page.getByRole('button', { name: 'New group', exact: true }).isDisabled())
    // A failed full read begun after write settlement is also superseded by recovery.
    const releaseFailedRecoveryRead = await staleRefresh('/api/config')
    failSave = false; failReload = false
    await page.getByRole('button', { name: 'Reload policy' }).click(); await poll(async () => await page.getByRole('alert').count() === 0, 'Reload clears uncertainty')
    await releaseFailedRecoveryRead(); await flushFrames()
    assert.equal(await page.getByRole('alert').count(), 0, 'Successful policy recovery suppresses the older failed full load')
    assert.match(await edge().getAttribute('aria-label'), /→/)
    // Group creation and deletion use the existing API contract.
    const releaseGroupCreate = await staleRefresh('/api/config')
    await page.getByRole('button', { name: 'New group', exact: true }).click(); assert.ok(await page.getByRole('dialog').getByLabel('Name', { exact: true }).evaluate(el => document.activeElement === el), 'New group focuses its name'); await page.getByRole('dialog').getByLabel('Name', { exact: true }).fill('Research'); await page.getByRole('button', { name: 'Create', exact: true }).click(); await node('new-group').waitFor()
    await releaseGroupCreate(); assert.equal(await node('new-group').count(), 1, 'Old groups GET cannot drop a confirmed creation')
    const releaseGroupDelete = await staleRefresh('/api/config')
    await node('new-group').click(); await page.getByRole('button', { name: 'Delete group', exact: true }).click(); await poll(async () => await node('new-group').count() === 0, 'Group deleted')
    await releaseGroupDelete(); assert.equal(await node('new-group').count(), 0, 'Old groups GET cannot resurrect a deleted group')
    await english(); await screenshot('groups-connected')
    await page.setViewportSize({ width: 390, height: 844 }); await poll(groupsVisible, 'Canvas fits after resizing'); await noOverflow()
    await page.setViewportSize({ width: 1440, height: 1000 }); await poll(groupsVisible, 'Canvas fits after expanding')
    await navigate('Peers')
    const peerBoxes = await page.locator('.peer-card').evaluateAll(cards => cards.map(card => { const b = card.getBoundingClientRect(); return { width: b.width, height: b.height, x: b.x, y: b.y } }))
    assert.ok(peerBoxes.every(b => b.height < 120 && b.width > b.height * 3), 'Peers use compact horizontal rows')
    assert.ok(peerBoxes[1].y > peerBoxes[0].y && peerBoxes[1].x === peerBoxes[0].x, 'Peer rows form a vertical list')
    await page.getByLabel('Search peers').fill('10.77.0.2'); assert.equal(await page.locator('.peer-card').count(), 1); await page.getByLabel('Clear search').click()
    // A and B may move concurrently, but neither can reenter while its own request is pending.
    const moveA = page.getByLabel('Group for MacBook Pro'), moveB = page.getByLabel('Group for Build server')
    const deleteA = page.getByLabel('Delete peer MacBook Pro'), deleteB = page.getByLabel('Delete peer Build server')
    const heldA = holdNext('PUT', '/api/peers/mac/group'), heldB = holdNext('PUT', '/api/peers/server/group')
    await moveA.selectOption('operations'); await heldA.requested
    assert.ok(await moveA.isDisabled() && await deleteA.isDisabled(), 'A move locks both same-peer mutations')
    assert.ok(await moveB.isEnabled(), 'Different peer remains available for concurrent move')
    await moveB.selectOption('engineering'); await heldB.requested
    assert.ok(await moveA.isDisabled() && await moveB.isDisabled() && await deleteA.isDisabled() && await deleteB.isDisabled(), 'Starting B must not unlock A')
    const peerRequestCount = mutations.filter(m => m.path.startsWith('/api/peers/')).length
    // Dispatch browser DOM events too: the App guard, not just a disabled select,
    // rejects same-peer reentry. This still runs the production React event path.
    await moveA.evaluate(el => { el.value = 'services'; el.dispatchEvent(new Event('change', { bubbles: true })) })
    await deleteA.dispatchEvent('click'); await flushFrames()
    assert.equal(mutations.filter(m => m.path.startsWith('/api/peers/')).length, peerRequestCount, 'No same-peer move/delete request while A is pending')
    await heldB.release(); await poll(async () => await moveB.isEnabled(), 'B finishes independently')
    assert.ok(await moveA.isDisabled() && await deleteA.isDisabled(), 'B completion clears only B')
    const heldB2 = holdNext('PUT', '/api/peers/server/group')
    await moveB.selectOption('services'); await heldB2.requested
    await heldA.release(); await poll(async () => await moveA.isEnabled(), 'A finishes independently')
    assert.equal(await moveA.inputValue(), 'operations', 'A response confirms its original move')
    assert.ok(await moveB.isDisabled() && await deleteB.isDisabled(), 'A completion must not clear the newer B request')
    const heldA2 = holdNext('PUT', '/api/peers/mac/group')
    await moveA.selectOption('services'); await heldA2.requested
    await heldB2.release(); await poll(async () => await moveB.isEnabled(), 'Second B move completes')
    assert.ok(await moveA.isDisabled() && await deleteA.isDisabled(), 'Second B completion leaves second A move locked')
    await heldA2.release(); await poll(async () => await moveA.isEnabled() && await deleteA.isEnabled(), 'Second A move completes')
    assert.equal(await moveA.inputValue(), 'services'); assert.equal(await moveB.inputValue(), 'services')
    assert.equal(peers.find(p => p.id === 'mac').group_id, 'services'); assert.equal(peers.find(p => p.id === 'server').group_id, 'services')
    console.log('PASS: interleaved A/B peer moves remain independently locked, reject same-peer reentry, and clear only their own pending state')
    const releasePeerMove = await staleRefresh('/api/peers')
    await page.getByLabel('Group for MacBook Pro').selectOption('operations'); await page.getByText('Group updated', { exact: true }).waitFor()
    await releasePeerMove(); assert.equal(peers[0].group_id, 'operations'); assert.equal(await page.getByLabel('Group for MacBook Pro').inputValue(), 'operations', 'Old peers GET cannot undo a confirmed move')
    const releasePeerCreate = await staleRefresh('/api/peers')
    await page.getByRole('button', { name: 'New peer', exact: true }).click(); await page.getByRole('dialog').getByLabel('Name', { exact: true }).fill('Test laptop'); await page.getByRole('button', { name: 'Create', exact: true }).click(); await page.getByRole('heading', { name: 'Peer ready' }).waitFor(); await english()
    await releasePeerCreate(); assert.equal(await page.locator('.peer-card').count(), 3, 'Old peers GET cannot drop a confirmed creation')
    const download = page.waitForEvent('download'); await page.getByRole('button', { name: 'Download', exact: true }).click(); const configDownload = await download
    assert.equal(configDownload.suggestedFilename(), 'Test-laptop.conf')
    assert.equal(await readFile(await configDownload.path(), 'utf8'), peerConfig, 'Downloaded file preserves the exact QR payload')
    await page.getByRole('button', { name: 'Done', exact: true }).click()
    const releasePeerDelete = await staleRefresh('/api/peers')
    await page.getByLabel('Delete peer Test laptop').click(); await poll(async () => peers.length === 2 && await page.locator('.peer-card').count() === 2, 'Peer deleted')
    await releasePeerDelete(); assert.equal(await page.locator('.peer-card').count(), 2, 'Old peers GET cannot resurrect a deleted peer'); await screenshot('peers')
    await navigate('Forwards')
    const releaseForwardCreate = await staleRefresh('/api/config')
    await page.getByRole('button', { name: 'New forward', exact: true }).click(); await page.getByRole('dialog').getByLabel('Name', { exact: true }).fill('Test service'); await page.getByRole('dialog').getByLabel('Hub port', { exact: true }).fill('8080'); await page.getByRole('dialog').getByLabel('Target port', { exact: true }).fill('8000'); await page.getByRole('alert').waitFor(); assert.ok(await page.getByRole('button', { name: 'Create', exact: true }).isDisabled())
    await page.getByRole('dialog').getByLabel('Protocol', { exact: true }).selectOption('udp'); await page.getByRole('dialog').getByLabel('Engineering', { exact: false }).check(); await page.getByRole('button', { name: 'Create', exact: true }).click(); await poll(async () => forwards.length === 2 && await page.getByRole('dialog').count() === 0 && await page.locator('.forward-card').count() === 2, 'Forward created'); await english(); await screenshot('forwards')
    for (const width of [1024, 800, 720]) { await page.setViewportSize({ width, height: 900 }); await flushFrames(); await noOverflow(); await screenshot(`forwards-${width}`) }
    await page.setViewportSize({ width: 1440, height: 1000 })
    await releaseForwardCreate(); assert.equal(await page.locator('.forward-card').count(), 2, 'Old forwards GET cannot drop a confirmed creation')
    const releaseForwardDelete = await staleRefresh('/api/config')
    await page.getByLabel('Delete forward Test service').click(); await page.getByText('Forward deleted', { exact: true }).waitFor()
    await releaseForwardDelete(); assert.equal(forwards.length, 1); assert.equal(await page.locator('.forward-card').count(), 1, 'Old forwards GET cannot resurrect a deleted forward')
    console.log('PASS: delayed groups/peers/forwards reads preserve confirmed create, move, and delete mutations; busy settles')
    await navigate('Settings'); await page.getByLabel('Endpoint', { exact: true }).fill('vpn2.example.com:51820'); await page.getByRole('button', { name: 'Save changes', exact: true }).click(); await poll(async () => settings.endpoint === 'vpn2.example.com:51820' && await page.getByRole('button', { name: 'Save changes', exact: true }).count() === 1, 'Defaults saved'); await english(); await screenshot('settings')
    // Saving is owned by the resource/session, not the remounted Settings form.
    const firstNavigatedSave = holdNext('PUT', '/api/settings')
    await page.getByLabel('Endpoint', { exact: true }).fill('first-navigation.example.com:51820')
    await page.getByRole('button', { name: 'Save changes', exact: true }).click(); await firstNavigatedSave.requested
    const settingsRequestCount = mutations.filter(m => m.path === '/api/settings').length
    await navigate('Overview'); await navigate('Settings')
    await page.getByLabel('Endpoint', { exact: true }).fill('blocked-navigation.example.com:51820')
    assert.ok(await page.getByRole('button', { name: 'Saving…', exact: true }).isDisabled(), 'Remounted Settings still owns the in-flight save')
    await page.locator('.settings-form').evaluate(form => form.requestSubmit()); await flushFrames()
    assert.equal(mutations.filter(m => m.path === '/api/settings').length, settingsRequestCount, 'Navigation cannot launch a second same-session Settings PUT')
    await firstNavigatedSave.release(); await poll(async () => await page.getByRole('button', { name: 'Save changes', exact: true }).count() === 1, 'First navigated save settles')
    assert.equal(await page.getByLabel('Endpoint', { exact: true }).inputValue(), 'first-navigation.example.com:51820', 'Confirmed response updates the remounted form')
    const secondNavigatedSave = holdNext('PUT', '/api/settings')
    await page.getByLabel('Endpoint', { exact: true }).fill('second-navigation.example.com:51820')
    await page.getByRole('button', { name: 'Save changes', exact: true }).click(); await secondNavigatedSave.requested
    await navigate('Peers'); await navigate('Settings')
    assert.ok(await page.getByRole('button', { name: 'Saving…', exact: true }).isDisabled(), 'A later save also remains locked across navigation')
    await secondNavigatedSave.release(); await poll(async () => await page.getByRole('button', { name: 'Save changes', exact: true }).count() === 1, 'Second navigated save settles')
    assert.equal(settings.endpoint, 'second-navigation.example.com:51820')
    assert.equal(await page.getByLabel('Endpoint', { exact: true }).inputValue(), settings.endpoint)
    await navigate('Overview'); assert.equal(await page.locator('.hub-summary').innerText().then(text => text.includes(settings.endpoint)), true, 'Overview retains the latest settings after navigation')
    await navigate('Settings')
    console.log('PASS: delayed same-session Settings saves stay locked across navigation and the latest confirmed defaults persist')
    // Settings errors use the backend's plain-text response contract too.
    failSettings = true; await page.getByLabel('Endpoint', { exact: true }).fill('vpn3.example.com:51820'); await page.getByRole('button', { name: 'Save changes', exact: true }).click(); await page.getByRole('alert').filter({ hasText: 'setup required' }).waitFor(); failSettings = false
    // The previous session's refresh must not clear the new session's busy state.
    const oldSessionLoad = holdNext('GET', '/api/config')
    await refreshSettled(); await refresh.click(); await oldSessionLoad.requested
    await page.getByRole('button', { name: 'Administrator Sign out' }).click(); await page.getByLabel('Access token').waitFor()
    const newSessionLoad = holdNext('GET', '/api/config')
    await login(); await newSessionLoad.requested
    await oldSessionLoad.release(); await flushFrames()
    assert.ok(await refresh.isDisabled(), 'An old session response cannot clear the new refresh spinner')
    await newSessionLoad.release(); await refreshSettled(); await navigate('Settings')
    console.log('PASS: old-session refresh does not clear new-session busy state')
    // A settings response from the signed-out session must never update a newer session.
    for (const failed of [false, true]) {
      const oldSettings = holdNext('PUT', '/api/settings')
      failSettings = failed
      await page.getByLabel('Endpoint', { exact: true }).fill('old-session.example.com:51820')
      await page.getByRole('button', { name: 'Save changes', exact: true }).click(); await oldSettings.requested
      await page.getByRole('button', { name: 'Administrator Sign out' }).click(); await page.getByLabel('Access token').waitFor()
      assert.equal(await page.getByLabel('Access token').inputValue(), '')
      failSettings = false; settings = { ...settings, endpoint: 'new-session.example.com:51820', persistent_keepalive: 30 }
      await login(); await refreshSettled(); await navigate('Settings')
      assert.equal(await page.getByLabel('Endpoint', { exact: true }).inputValue(), settings.endpoint)
      const currentSettings = holdNext('PUT', '/api/settings')
      await page.getByLabel('Endpoint', { exact: true }).fill('current-session-save.example.com:51820')
      await page.getByRole('button', { name: 'Save changes', exact: true }).click(); await currentSettings.requested
      await oldSettings.release(); await flushFrames(); await screenshot(`race-settings-${failed ? 'failure' : 'success'}-after-old-response`)
      assert.equal(settings.endpoint, 'current-session-save.example.com:51820', 'Server fixture retains the newer defaults')
      assert.equal(await page.getByLabel('Endpoint', { exact: true }).inputValue(), 'current-session-save.example.com:51820', 'Late Settings response must not overwrite the new session')
      assert.equal(await page.getByLabel('Keepalive', { exact: false }).inputValue(), '30')
      assert.ok(await page.getByRole('button', { name: 'Saving…', exact: true }).isDisabled(), 'Old-session completion cannot clear the current settings save lock')
      assert.equal(await page.getByText('Settings saved', { exact: true }).count(), 0, 'No stale Settings success toast')
      assert.equal(await page.getByRole('alert').count(), 0, 'No stale Settings error')
      await currentSettings.release(); await poll(async () => await page.getByRole('button', { name: 'Save changes', exact: true }).count() === 1, 'Current-session save settles independently')
      assert.equal(await page.getByLabel('Endpoint', { exact: true }).inputValue(), settings.endpoint)
    }
    await screenshot('race-settings-new-session')
    console.log('PASS: late Settings success and failure after sign-out/re-login cannot change new-session defaults, pending-save lock, toast, or errors')
    // Narrow layout: all pages and dialogs remain usable without horizontal overflow.
    await page.setViewportSize({ width: 390, height: 844 })
    for (const name of ['Overview', 'Peers', 'Groups', 'Forwards', 'Settings']) {
      await navigate(name); await noOverflow(); await english()
      if (name === 'Peers') assert.ok(await page.locator('.peer-card').evaluateAll(cards => cards.every(card => card.getBoundingClientRect().height < 170)), 'Mobile peer rows stay compact')
      if (name === 'Groups') { await node('engineering').click(); await page.getByLabel('Close group details').click(); await poll(async () => await page.getByLabel('Close group details').count() === 0, 'Group details close on mobile') }
      await screenshot(`mobile-${name.toLowerCase()}`)
    }
    // Operations has a real incoming ACL reference to Engineering, matching the backend's cascade case.
    // Clear the existing edge and create the incoming rule through the UI before deletion.
    await navigate('Groups')
    while (await edge().count()) { await edge().click(); await edge().focus(); await page.keyboard.press('Delete', { delay: 50 }); await poll(async () => await edge().count() === 0, 'Existing edge removed') }
    await save({ engineering: ['engineering'] }); await connect('operations', 'engineering'); await poll(async () => await edge().count() === 1 && (await edge().getAttribute('aria-label')).includes('Operations'), 'Incoming Operations → Engineering ACL is visible'); await save({ engineering: ['engineering', 'operations'], operations: ['engineering'] })
    // Both Engineering peers were moved/deleted above, so backend group-deletion restrictions permit the request.
    assert.deepEqual(groups.find(g => g.id === 'operations').allowed_groups, ['engineering'])
    const releaseGroupCascade = await staleRefresh('/api/config')
    await node('engineering').click(); await page.getByRole('button', { name: 'Delete group', exact: true }).click()
    await poll(async () => !groups.some(g => g.id === 'engineering') && !forwards[0].allowed_group_ids.includes('engineering') && await node('engineering').count() === 0 && await edge().count() === 0, 'Group deletion cascades allowlists')
    assert.deepEqual(groups.find(g => g.id === 'operations').allowed_groups, [], 'Server cascade removes incoming ACL reference')
    assert.equal(await page.locator('.react-flow__edge').count(), 0, 'Local policy graph drops the incoming ACL edge')
    await releaseGroupCascade()
    await navigate('Forwards'); assert.equal(await page.locator('.allow-chips').innerText(), 'No access', 'Old forwards GET cannot restore a deleted group allowlist')
    // A peer deletion cascades its dependent forwards in both server fixtures and UI state, freeing its port.
    await navigate('Peers')
    const releasePeerCascade = await staleRefresh('/api/config')
    await page.getByLabel('Delete peer Build server').click(); await poll(async () => peers.length === 1 && forwards.length === 0 && await page.locator('.peer-card').count() === 1, 'Peer deletion cascades target forwards')
    await releasePeerCascade()
    await navigate('Forwards'); assert.equal(await page.locator('.forward-card').count(), 0)
    console.log('PASS: delayed forwards reads cannot undo group allowlist or peer-target deletion cascades')
    await page.getByRole('button', { name: 'New forward', exact: true }).first().click(); await page.getByRole('dialog').getByLabel('Name', { exact: true }).fill('Reused port'); await page.getByRole('dialog').getByLabel('Hub port', { exact: true }).fill('8080'); await page.getByRole('dialog').getByLabel('Target port', { exact: true }).fill('8000'); await page.getByRole('dialog').getByLabel('Target peer', { exact: true }).selectOption('mac'); await page.getByRole('button', { name: 'Create', exact: true }).click(); await poll(() => forwards.length === 1 && forwards[0].target_peer_id === 'mac', 'Cascade frees the forward port for reuse')
    await navigate('Groups'); await page.getByRole('button', { name: 'New group', exact: true }).click(); await noOverflow(); await english(); await screenshot('mobile-dialog'); await page.keyboard.press('Escape')
    // Fresh setup, empty states, session reset, and no persisted access token.
    await page.getByRole('button', { name: 'Open navigation' }).click(); await page.getByRole('button', { name: 'Administrator Sign out' }).click(); await page.getByLabel('Access token').waitFor()
    configured = false; groups = []; peers = []; forwards = []
    await page.getByLabel('Access token').fill('ui-test-token'); await page.getByRole('button', { name: 'Connect', exact: true }).click(); await page.getByRole('heading', { name: 'Create your network.' }).waitFor(); assert.equal(await page.getByLabel('Subnet', { exact: false }).inputValue(), '10.10.10.0/24'); await english(); await noOverflow(); await screenshot('mobile-setup')
    setupCreateStatus = 409; setupCreateError = 'setup already completed'
    await page.getByLabel('Endpoint', { exact: true }).fill('vpn.example.com:51820'); await page.getByRole('button', { name: 'Create network' }).click(); await page.getByRole('heading', { name: 'Overview', exact: true }).waitFor(); assert.equal(settings.subnet, '10.20.30.0/24', 'A 409 reconciles by reading saved setup status')
    await page.getByRole('button', { name: 'Open navigation' }).click(); await page.getByRole('button', { name: 'Administrator Sign out' }).click(); await page.getByLabel('Access token').waitFor(); configured = false; setupCreateStatus = 503; setupCreateError = 'settings saved, but runtime activation was not acknowledged; inspect setup status and restart the service before provisioning'
    await page.getByLabel('Access token').fill('ui-test-token'); await page.getByRole('button', { name: 'Connect', exact: true }).click(); await page.getByRole('heading', { name: 'Create your network.' }).waitFor(); await page.getByLabel('Endpoint', { exact: true }).fill('vpn.example.com:51820'); await page.getByRole('button', { name: 'Create network' }).click(); assert.equal(await page.getByRole('alert').innerText(), 'settings saved, but runtime activation was not acknowledged; inspect setup status and restart the service before provisioning')
    assert.equal(configured, true, 'The service persists setup before an activation failure response')
    await page.reload(); await page.getByLabel('Access token').waitFor()
    await page.getByLabel('Access token').fill('ui-test-token'); await page.getByRole('button', { name: 'Connect', exact: true }).click(); await page.getByRole('heading', { name: 'Overview', exact: true }).waitFor(); assert.equal(settings.endpoint, 'vpn.example.com:51820', 'Reload recovers setup persisted before activation failed')
    await page.getByRole('button', { name: 'Open navigation' }).click(); await page.getByRole('button', { name: 'Administrator Sign out' }).click(); await page.getByLabel('Access token').waitFor()
    configured = false; setupCreateStatus = 200; setupCreateError = ''; await page.reload(); await page.getByLabel('Access token').waitFor()
    await page.getByLabel('Access token').fill('ui-test-token'); await page.getByRole('button', { name: 'Connect', exact: true }).click(); await page.getByRole('heading', { name: 'Create your network.' }).waitFor();
    await page.getByLabel('Endpoint', { exact: true }).fill('vpn.example.com:51820'); await page.getByRole('button', { name: 'Create network' }).click(); await page.getByRole('heading', { name: 'Overview', exact: true }).waitFor(); assert.equal(settings.subnet, '10.10.10.0/24'); assert.equal(mutations.find(m => m.path === '/api/setup' && m.method === 'POST').body.subnet, '10.10.10.0/24')
    for (const name of ['Overview', 'Peers', 'Groups', 'Forwards']) { await navigate(name); await english(); await noOverflow() }
    await page.reload(); await page.getByLabel('Access token').waitFor(); assert.equal(await page.getByLabel('Access token').inputValue(), '')
    assert.deepEqual(runtimeErrors, [], 'No runtime exceptions')
    assert.equal(heldResponses.size, 0, 'All deterministic response barriers were exercised')
    assert.ok(mutations.every(m => m.path.startsWith('/api/')), 'Existing API paths only')
    console.log('PASS: group details closing, compact peer rows, graph direction, drag, persistence, deletion, self-access, atomic rejection, recovery, CRUD, English, mobile, setup, session reset, and stale-response regressions')
  }
  if (requestedScenarios.length) await page.goto(url)
  else await runCore()
  await page.setViewportSize({ width: 1440, height: 1000 })
  await page.evaluate(() => localStorage.clear())
  await runRegressions()
} catch (error) {
  if (page) {
    try {
      await mkdir(screenshots, { recursive: true })
      await page.screenshot({ path: resolve(screenshots, 'failure.png'), fullPage: true })
      await writeFile(resolve(screenshots, 'failure.txt'), `${error.stack ?? error}\n\n${await page.locator('body').innerText()}`)
      await page.context().tracing.stop({ path: resolve(screenshots, 'failure-trace.zip') })
    } catch (diagnosticError) { console.error('Unable to capture UI failure artifacts:', diagnosticError) }
  }
  throw error
} finally {
  await browser?.close()
  await new Promise(r => server.close(r))
}
