// Whole-run profiling must remain usable before any canister has been traced.
// These fixtures follow rs/pocket_ic_server/profiling/system/contract.json; native
// resource/ledger validation is performed by the Rust integration tests.
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const template = fs.readFileSync(path.join(__dirname, 'viewer.html'), 'utf8');
const contract = JSON.parse(fs.readFileSync(path.join(__dirname, '../system/contract.json'), 'utf8'));
const roundContract = JSON.parse(fs.readFileSync(path.join(__dirname, '../system/fixtures/round_budget.json'), 'utf8'));
let browser;
before(async () => { browser = await chromium.launch({ headless: true,
  ...(process.env.CHROMIUM_PATH ? { executablePath: process.env.CHROMIUM_PATH } : {}), args: ['--no-sandbox'] }); });
after(async () => { if (browser) await browser.close(); });
const clone = value => JSON.parse(JSON.stringify(value));

function fixture(id = 'run-123') {
  const data = clone(contract);
  data.run_id = id; data.name = id === 'run-123' ? 'Ledger transfers' : 'Other workload';
  data.status = 'stopped'; data.window.foreground_finished = true; data.window.drain_finished = false;
  data.components.push({ component_id: 'ic.state.hashing', label: 'State hashing', exclusive_cpu_ns: '40000000',
    inclusive_cpu_ns: '40000000', wall_ns: '100000000', exclusive_wall_ns: '100000000', count: '2', process_ids: [123], attribution: 'measured_scope' });
  data.summary.cpu_time_ns = '240000000'; data.summary.attributed_cpu_ns = '160000000'; data.summary.unattributed_cpu_ns = '80000000';
  data.summary.average_core_equivalents = .24; data.summary.capacity_utilization = .03;
  data.events.push({ ...clone(data.events[0]), id: '123:2', component_id: 'ic.state.hashing', pid: 123,
    start_ns: '400000000', end_ns: '500000000', wall_ns: '100000000', exclusive_cpu_ns: '40000000', cpu_ns: '40000000', parent_id: '123:1', attributes: { canister_id: 'bbbbb-bb', callback_id: '7' } });
  data.flows.events = clone(data.events); data.flows.edges = [{ id: 'edge-1', source_event_id: '123:1', target_event_id: '123:2', kind: 'stream_induction', causal: true, identity: 'callback:7', attribution: 'observed_link' }]; data.flows.unresolved_joins = '1';
  data.resources.samples = Array.from({ length: 11 }, (_, i) => ({ sequence: String(i), time_ns: String(i * 100000000), cpu_time_ns: String(i * 24000000), user_cpu_ns: String(i * 18000000), system_cpu_ns: String(i * 6000000),
    rss_bytes: String(90000000 + i * 1000000), pss_bytes: null, cgroup_memory_bytes: null, read_bytes: String(i * 4096), write_bytes: String(i * 8192), minor_faults: String(i * 3), major_faults: '1', process_count: 1, processes: [] }));
  data.pricing.rows = [{ label: 'Wasm instructions', amount: '1428474', unit: 'ic_instructions', scope: 'selected instances', rule_id: 'ic.wasm.execution' }, { label: 'Scheduler allowance', amount: '2000000', unit: 'round_instructions', scope: 'round', rule_id: 'ic.scheduler.slice.v1' }];
  data.limits.configuration = { max_instructions_per_round: '4000000000' };
  data.limits.events = [{ ...clone(data.events[0]), operation: 'round_budget_exhausted', attributes: { reason: 'round_instruction_limit', remaining: '0' } }];
  return data;
}
function base(data) {
  const result = clone(data);
  for (const key of ['components', 'resources', 'events', 'flows', 'rounds', 'limits', 'pricing']) delete result[key];
  return result;
}
async function openSystem(options = {}) {
  const page = await browser.newPage({ viewport: options.viewport || { width: 1440, height: 900 } });
  const runs = (options.runs || [fixture()]).map(clone), requests = [], errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.route('http://system.test/**', async route => {
    const request = route.request(), url = new URL(request.url()); requests.push({ path: url.pathname, query: Object.fromEntries(url.searchParams), method: request.method(), body: request.postData() });
    let data;
    if (url.pathname === '/api/traces') data = { server_generation: 'generation-1', server_binary_hash: 'binary-1', instances: [] };
    else if (url.pathname === '/api/profiling/runs' && request.method() === 'POST') {
      const next = fixture('new-run'); next.name = request.postDataJSON().name; next.status = 'running'; next.window.foreground_finished = false;
      runs.unshift(next); data = base(next);
    } else if (url.pathname === '/api/profiling/runs') data = { schema_version: 1, runs: runs.map(base) };
    else if (url.pathname.startsWith('/api/profiling/runs/')) {
      const [, , , , runId, view] = url.pathname.split('/');
      const run = runs.find(item => item.run_id === runId);
      if (!run) return route.fulfill({ status: 404, contentType: 'application/json', body: JSON.stringify({ error: 'Run not found' }) });
      if (options.delay && view === options.delay.view && runId === options.delay.runId) await new Promise(resolve => setTimeout(resolve, options.delay.ms));
      if (view === 'stop') { run.status = 'stopped'; run.window.foreground_finished = true; data = base(run); }
      else if (view === 'render.svg') return route.fulfill({ contentType: 'image/svg+xml', body: `<svg xmlns="http://www.w3.org/2000/svg"><metadata>${url.searchParams.get('query_id')}</metadata></svg>` });
      else if (view === 'export') return route.fulfill({ contentType: 'application/octet-stream', body: 'profile-fixture' });
      else { data = base(run); data.query_id = `${runId}-${view}-${url.searchParams.get('start_ns') || '0'}-${url.searchParams.get('end_ns') || 'full'}${url.searchParams.has('subnet_id') ? `-${url.searchParams.get('subnet_id')}` : ''}${url.searchParams.has('round_id') ? `-${url.searchParams.get('round_id')}` : ''}${url.searchParams.get('round_details') === 'false' ? '-compact' : ''}`;
        if (Object.hasOwn(run, view)) data[view] = clone(run[view]);
        if (view === 'rounds' && data.rounds && url.searchParams.has('subnet_id')) data.rounds.rows = data.rounds.rows.filter(row => row.subnet_id === url.searchParams.get('subnet_id'));
        if (view === 'rounds' && data.rounds && url.searchParams.has('round_id')) data.rounds.rows = data.rounds.rows.filter(row => row.id === url.searchParams.get('round_id'));
        if (view === 'rounds' && data.rounds && url.searchParams.get('round_details') === 'false') {
          data.rounds.detail_mode = 'summary';
          data.rounds.rows = data.rounds.rows.map(row => ({ ...row, iterations: [], detail_mode: 'summary', details_omitted_by_query: true }));
        }
        if (url.searchParams.has('start_ns')) data.window.start_ns = url.searchParams.get('start_ns');
        if (url.searchParams.has('end_ns')) data.window.end_ns = url.searchParams.get('end_ns'); }
    } else if (url.pathname.startsWith('/api/')) return route.fulfill({ status: 404, contentType: 'application/json', body: '{"error":"Unsupported fixture route"}' });
    else return route.fulfill({ contentType: 'text/html', body: template.replace('<script type="application/json" id="trace-data">null</script>', '<script type="application/json" id="trace-data">{"live":{"api":"api","system_profiling":true}}</script>') });
    return route.fulfill({ contentType: 'application/json', body: JSON.stringify(data) });
  });
  await page.goto('http://system.test/');
  await page.waitForFunction(() => window.systemTraceViewer?.state.supported === true && !window.systemTraceViewer.state.pending);
  await page.evaluate(() => { window.systemTraceViewer.state.live = false; window.systemTraceViewer.render(); });
  return { page, runs, requests, errors, close: async () => { await page.evaluate(() => window.systemTraceViewer.activate(false)); await page.close(); } };
}
async function view(page, name) { await page.locator(`[data-system-view="${name}"]`).click(); await page.waitForFunction(() => !window.systemTraceViewer.state.pending); }
async function fits(page) {
  const dimensions = await page.evaluate(() => ({ width: innerWidth, height: innerHeight, documentWidth: document.documentElement.scrollWidth, documentHeight: document.documentElement.scrollHeight }));
  assert.ok(dimensions.documentWidth <= dimensions.width, JSON.stringify(dimensions)); assert.ok(dimensions.documentHeight <= dimensions.height, JSON.stringify(dimensions));
  for (const selector of ['#system-tabs', '#system-cards', '.system-main', '.system-brush']) {
    const box = await page.locator(selector).boundingBox(); assert.ok(box && box.height > 0 && box.y >= 0 && box.y + box.height <= dimensions.height + 1, `${selector} ${JSON.stringify(box)}`);
  }
  for (const selector of ['#workspace-tabs', '#inspector-btn', '#theme-btn']) {
    const box = await page.locator(selector).boundingBox(); assert.ok(box && box.x >= 0 && box.x + box.width <= dimensions.width + 1, `${selector} ${JSON.stringify(box)}`);
  }
}

test('fresh viewer exposes run capture before any canister trace exists', async () => {
  const app = await openSystem({ runs: [] });
  assert.equal(await app.page.locator('#workspace-tab-system').getAttribute('aria-selected'), 'true');
  assert.equal(await app.page.locator('#system-workspace').isVisible(), true);
  assert.equal(await app.page.evaluate(() => window.memoryTraceViewer.model), null);
  assert.match(await app.page.locator('#system-overview-chart').innerText(), /Capture the whole run/);
  await app.page.locator('#system-start').click(); await app.page.locator('#system-capture-name').fill('Application fan-out'); await app.page.locator('#system-start-form button[type="submit"]').click();
  await app.page.waitForFunction(() => window.systemTraceViewer.state.runId === 'new-run' && !window.systemTraceViewer.state.pending);
  const created = app.requests.find(request => request.path === '/api/profiling/runs' && request.method === 'POST');
  assert.deepEqual(JSON.parse(created.body), { name: 'Application fan-out', sample_interval_ms: 100, backend: 'pocketic' });
  assert.equal(await app.page.locator('#system-stop').isEnabled(), true); await fits(app.page); assert.deepEqual(app.errors, []); await app.close();
});

test('all System views fit target viewports and keep frame geometry stable', async () => {
  for (const viewport of [{ width: 1440, height: 900 }, { width: 1366, height: 768 }]) {
    const app = await openSystem({ viewport });
    await fits(app.page); const frame = await app.page.locator('.system-main').boundingBox(), brush = await app.page.locator('.system-brush').boundingBox();
    assert.match(await app.page.locator('#system-cards').innerText(), /0.24 core·s/); assert.match(await app.page.locator('#system-cards').innerText(), /summed RSS/);
    for (const name of ['calls', 'rounds', 'components', 'resources', 'pricing', 'overview']) {
      await view(app.page, name); await fits(app.page);
      assert.deepEqual(await app.page.locator('.system-main').boundingBox(), frame); assert.deepEqual(await app.page.locator('.system-brush').boundingBox(), brush);
      if (process.env.SYSTEM_UI_SCREENSHOT_DIR) {
        fs.mkdirSync(process.env.SYSTEM_UI_SCREENSHOT_DIR, { recursive: true });
        await app.page.screenshot({ path: path.join(process.env.SYSTEM_UI_SCREENSHOT_DIR, `fixture-${viewport.width}x${viewport.height}-${name}.png`) });
      }
    }
    assert.equal(await app.page.locator('#system-overview-chart [data-system-event]').count(), 2);
    await app.page.locator('#system-overview-chart [data-system-event="123:1"]').click();
    assert.match(await app.page.locator('#system-inspector-summary').innerText(), /0.008 core·s/);
    await app.page.locator('[data-system-inspector="evidence"]').click(); assert.match(await app.page.locator('#system-inspector-evidence').innerText(), /"id": "123:1"/);
    assert.deepEqual(await app.page.locator('.system-main').boundingBox(), frame); assert.deepEqual(app.errors, []); await app.close();
  }
});

test('missing observations stay unavailable while measured zero remains zero', async () => {
  const run = fixture(); run.summary.cpu_time_ns = '0'; run.summary.user_cpu_ns = '0'; run.summary.system_cpu_ns = '0'; run.summary.average_core_equivalents = 0; run.summary.capacity_utilization = 0;
  run.summary.peak_rss_bytes = null; run.summary.read_bytes = null; run.summary.write_bytes = null; run.quality.dropped_events = '12';
  const app = await openSystem({ runs: [run] });
  assert.match(await app.page.locator('#system-cards').innerText(), /0 core·s/); assert.match(await app.page.locator('#system-cards').innerText(), /Unavailable/);
  assert.match(await app.page.locator('#system-coverage').innerText(), /12 dropped/);
  await view(app.page, 'resources'); await app.page.locator('[data-resource="network"]').click();
  assert.match(await app.page.locator('#system-resource-chart').innerText(), /Owned network traffic unavailable/);
  assert.match(await app.page.locator('#system-resource-caption').innerText(), /network-namespace totals are not per-process/);
  assert.deepEqual(app.errors, []); await app.close();
});

test('calls show observed links and do not claim an exact critical path', async () => {
  const run = fixture();
  run.flows.events[0].attributes.subnet_id = 'source-subnet';
  run.flows.events[1].attributes.subnet_id = 'destination-subnet';
  run.flows.events.push({ ...clone(run.flows.events[0]), id: 'receive-1', operation: 'stream_receive', start_ns: '650000000', end_ns: '650000000',
    attributes: { sender: 'aaaaa-aa', receiver: 'bbbbb-bb', source_subnet: 'source-subnet', destination_subnet: 'destination-subnet', subnet_id: 'destination-subnet', stream_index: '0' } });
  run.flows.events.push({ ...clone(run.flows.events[0]), id: 'same-subnet-output-1', operation: 'output_enqueue', start_ns: '700000000', end_ns: '700000000',
    attributes: { sender: 'aaaaa-aa', receiver: 'bbbbb-bb', source_subnet: 'source-subnet', destination_subnet: 'source-subnet', subnet_id: 'source-subnet', stream_index: '1' } });
  run.flows.edges.push({ id: 'structural-1', source_event_id: '123:1', target_event_id: '123:2', kind: 'scope_parent' },
    { id: 'identity-only-1', source_event_id: '123:1', target_event_id: '123:2', kind: 'observed_identity_sequence' });
  const app = await openSystem({ runs: [run] }); await view(app.page, 'calls');
  assert.match(await app.page.locator('#system-calls-note').innerText(), /exact critical path unavailable/);
  assert.match(await app.page.locator('#system-calls-caption').innerText(), /1 rendered explicit links · 1 unresolved joins/);
  assert.equal(await app.page.locator('#system-calls-chart path[marker-end]').count(), 1);
  assert.doesNotMatch(await app.page.locator('#system-calls-chart').innerText(), /multiple subnets/);
  await app.page.locator('[data-call-detail="all"]').click();
  assert.equal(await app.page.locator('#system-calls-chart path[marker-end]').count(), 1);
  assert.match(await app.page.locator('#system-calls-caption').innerText(), /identity-only relations are not causal arrows/);
  assert.deepEqual(app.errors, []); await app.close();
});

test('range filtering creates a new query and image export names that exact query', async () => {
  const app = await openSystem(); const full = await app.page.evaluate(() => window.systemTraceViewer.query.query_id);
  await app.page.evaluate(() => window.systemTraceViewer.setRange(100000000, 600000000)); await app.page.waitForFunction(() => !window.systemTraceViewer.state.pending);
  const selected = await app.page.evaluate(() => window.systemTraceViewer.query.query_id); assert.notEqual(selected, full); assert.match(selected, /100000000-600000000/);
  assert.match(await app.page.locator('#system-range-label').innerText(), /Selected interval/);
  const event = app.page.waitForEvent('download'); await app.page.locator('#system-render').click(); const download = await event;
  const buffers = []; for await (const part of await download.createReadStream()) buffers.push(part);
  assert.match(Buffer.concat(buffers).toString(), new RegExp(selected));
  const rendered = app.requests.find(request => request.path.endsWith('/render.svg')); assert.equal(rendered.query.query_id, selected);
  await app.page.locator('#system-range-reset').click(); await app.page.waitForFunction(() => !window.systemTraceViewer.state.pending);
  assert.equal(await app.page.evaluate(() => window.systemTraceViewer.state.range), null); assert.deepEqual(app.errors, []); await app.close();
});

test('run changes abort stale queries and retain no previous selection', async () => {
  const second = fixture('run-456'); second.summary.cpu_time_ns = '900000000';
  const app = await openSystem({ runs: [fixture(), second], delay: { runId: 'run-123', view: 'components', ms: 150 } });
  assert.equal(await app.page.evaluate(() => window.systemTraceViewer.state.runId), 'run-456');
  await app.page.locator('#system-run-select').selectOption('run-123');
  await app.page.waitForFunction(() => window.systemTraceViewer.state.runId === 'run-123' && !window.systemTraceViewer.state.pending);
  await app.page.locator('[data-system-view="components"]').click();
  await app.page.locator('#system-run-select').selectOption('run-456');
  await app.page.waitForFunction(() => window.systemTraceViewer.state.runId === 'run-456' && !window.systemTraceViewer.state.pending);
  await app.page.waitForTimeout(200);
  assert.equal(await app.page.evaluate(() => window.systemTraceViewer.query.run_id), 'run-456');
  assert.equal(await app.page.evaluate(() => window.systemTraceViewer.state.selected), null);
  assert.match(await app.page.locator('#system-cards').innerText(), /0.9 core·s/); assert.deepEqual(app.errors, []); await app.close();
});

test('finish capture preserves pending drain and uses a bounded explicit stop request', async () => {
  const run = fixture(); run.status = 'running'; run.window.foreground_finished = false;
  const app = await openSystem({ runs: [run] }); await app.page.locator('#system-stop').click();
  await app.page.waitForFunction(() => window.systemTraceViewer.query.status === 'stopped' && !window.systemTraceViewer.state.pending);
  assert.equal(await app.page.locator('#system-stop').isDisabled(), true);
  assert.match(await app.page.locator('#system-inspector-summary').innerText(), /Pending \/ not requested/);
  const stopped = app.requests.find(request => request.path.endsWith('/stop')); assert.deepEqual(JSON.parse(stopped.body), { drain_ms: 0, reason: 'Finished from the profiler viewer' });
  assert.deepEqual(app.errors, []); await app.close();
});

function roundFixture() {
  const run = fixture(); run.rounds = clone(roundContract.rounds); return run;
}
async function detail(page, name) { await page.locator(`[data-round-detail="${name}"]`).click(); }

test('rounds preserve signed counters, max-worker progression and exact captured limits', async () => {
  const app = await openSystem({ runs: [roundFixture()] }); await view(app.page, 'rounds');
  assert.equal(await app.page.locator('#system-round-subnet').inputValue(), 'application-subnet');
  const queries = app.requests.filter(request => request.path.endsWith('/rounds'));
  assert.equal(queries[0].query.round_details, 'false');
  assert.equal(queries.at(-1).query.round_id, 'fixture-app-7');
  assert.equal(queries.at(-1).query.limit, '1');
  assert.equal(queries.at(-1).query.round_details, undefined);
  assert.equal(await app.page.evaluate(() => window.systemTraceViewer.state.data.rounds.rounds.rows[0].iterations.length), 0);
  assert.equal(await app.page.evaluate(() => window.systemTraceViewer.state.data.roundDetail.rounds.rows[0].iterations.length), 2);
  assert.match(await app.page.locator('#system-cards').innerText(), /2\.022B \/ 4B/);
  assert.match(await app.page.locator('#system-cards').innerText(), /Final-slice reserve used/);
  assert.equal(await app.page.locator('[data-round-state="reserve_used"]').count(), 1);
  assert.match(await app.page.locator('#system-round-caption').innerText(), /2\.532B/);
  assert.equal(await app.page.locator('[data-round-gate]').getAttribute('data-round-gate'), '2000000001');
  const offsets = await app.page.locator('[data-round-item]').evaluateAll(rows => rows.map(row => row.dataset.roundOffset));
  assert.deepEqual(offsets, ['0', '0', '1012024000', '1012024000']);
  assert.match(await app.page.locator('#system-inspector-summary').innerText(), /2,000,000,001/);
  assert.match(await app.page.locator('#system-inspector-summary').innerText(), /-22,047,999/);
  await detail(app.page, 'limits');
  const limits = await app.page.locator('#system-round-detail-chart').innerText();
  assert.match(limits, /40,000,000,000 instructions/); assert.match(limits, /2,000,000,000 instructions/);
  assert.match(limits, /4,000,000,000 instructions/);
  assert.doesNotMatch(await app.page.locator('#system-round-caption').innerText(), /40B.*global/);
  assert.equal(await app.page.locator('#system-round-detail-chart tr').count(), 6);
  await app.page.locator('#system-round-page-next').click();
  assert.match(await app.page.locator('#system-round-detail-chart').innerText(), /Per-execution overhead/);
  assert.match(await app.page.locator('#system-round-detail-chart').innerText(), /4 workers/);
  await detail(app.page, 'canisters');
  await app.page.locator('[data-round-item]').first().click();
  assert.equal(await app.page.locator('[data-round-item][data-selected="true"]').count(), 1);
  await app.page.getByRole('button', { name: 'Show this canister’s slices →' }).click();
  assert.equal(await app.page.locator('[data-round-item-kind="round_slice"]').count(), 2);
  assert.equal(await app.page.locator('[data-round-item-kind="round_slice"]').evaluateAll(rows => rows.every(row => row.getAttribute('aria-label').includes('canister-0'))), true);
  assert.match(await app.page.locator('#system-round-caption').innerText(), /Whole-message limit 40B is per message/);
  assert.match(await app.page.locator('#system-cards').innerText(), /2\.022B \/ 4B/);
  assert.equal(await app.page.locator('[data-round-gate]').count(), 0);
  const immutableQuery = await app.page.evaluate(() => window.systemTraceViewer.query.query_id);
  const downloadEvent = app.page.waitForEvent('download'); await app.page.locator('#system-render').click(); await downloadEvent;
  const rendered = app.requests.find(request => request.path.endsWith('/render.svg'));
  assert.equal(rendered.query.view, 'rounds'); assert.equal(rendered.query.query_id, immutableQuery);
  assert.doesNotMatch(rendered.query.query_id, /-compact$/);
  assert.equal(rendered.query.render_round_id, 'fixture-app-7');
  assert.deepEqual(app.errors, []); await app.close();
});

test('round source defaults to active subnet and source change retains the real denominator', async () => {
  const run = roundFixture(), idle = clone(run.rounds.rows[0]);
  idle.id = 'fixture-nns-99'; idle.subnet_id = 'nns-subnet'; idle.round = '99'; idle.config_id = 'nns-config';
  idle.initial_instructions = '38000000001'; idle.remaining_instructions = '38000000001'; idle.global_budget_consumed = '0'; idle.guest_instructions = '0'; idle.sum_worker_consumed = '0'; idle.iterations = [];
  idle.nominal_budget_exceeded = false;
  run.rounds.configurations['nns-config'] = { ...run.rounds.configurations['fixture-config'], max_instructions_per_round: '40000000000' };
  run.rounds.rows.unshift(idle);
  run.rounds.summary.by_subnet.unshift({ subnet_id: 'nns-subnet', round_count: '100', guest_instructions: '0', slice_count: '0', global_budget_consumed: '0' });
  const app = await openSystem({ runs: [run] }); await view(app.page, 'rounds');
  assert.equal(await app.page.locator('#system-round-subnet').inputValue(), 'application-subnet');
  const appQuery = await app.page.evaluate(() => window.systemTraceViewer.query.query_id);
  await app.page.locator('#system-round-subnet').selectOption('nns-subnet');
  await app.page.waitForFunction(() => !window.systemTraceViewer.state.pending);
  assert.match(await app.page.locator('#system-cards').innerText(), /0 \/ 40B/);
  assert.equal(await app.page.locator('[data-round-state="unused"]').count(), 1);
  assert.equal(await app.page.locator('[data-round-id="fixture-app-7"]').count(), 0);
  const nnsQuery = await app.page.evaluate(() => window.systemTraceViewer.query.query_id); assert.notEqual(nnsQuery, appQuery);
  assert.match(nnsQuery, /nns-subnet/);
  assert.equal(app.requests.filter(request => request.path.endsWith('/rounds')).at(-1).query.subnet_id, 'nns-subnet');
  assert.equal(await app.page.evaluate(() => window.systemTraceViewer.state.selected.value.subnet_id), 'nns-subnet');
  assert.deepEqual(app.errors, []); await app.close();
});

test('round states distinguish near gate, exact gate, reserve use and nominal accounting overrun', async () => {
  const run = roundFixture(), first = run.rounds.rows[0];
  for (const [id, remaining, consumed, exceeded] of [['near', '100000000', '1900000001', false], ['at', '0', '2000000001', false], ['over', '-2100000000', '4100000001', true]]) {
    const row = clone(first); row.id = id; row.round = String(run.rounds.rows.length + 7); row.remaining_instructions = remaining; row.global_budget_consumed = consumed; row.nominal_budget_exceeded = exceeded; run.rounds.rows.push(row);
  }
  const app = await openSystem({ runs: [run] }); await view(app.page, 'rounds');
  for (const state of ['near_gate', 'gate_reached', 'reserve_used', 'above_nominal']) assert.equal(await app.page.locator(`[data-round-state="${state}"]`).count(), 1, state);
  await app.page.locator('[data-round-id="at"]').click();
  assert.match(await app.page.locator('#system-cards').innerText(), /Dispatch gate reached/);
  await app.page.locator('[data-round-id="over"]').click();
  assert.match(await app.page.locator('#system-cards').innerText(), /Above nominal accounting/);
  assert.doesNotMatch(await app.page.locator('#system-cards').innerText(), /violation|failed/i);
  await app.page.locator('#system-round-zoom-in').click();
  assert.equal(await app.page.locator('[data-round-id]').count(), 2);
  await app.page.locator('#system-round-show-all').click(); assert.equal(await app.page.locator('[data-round-id]').count(), 4);
  assert.deepEqual(app.errors, []); await app.close();
});

test('rounds show unavailable data explicitly and bound detail geometry at both viewport sizes', async () => {
  for (const viewport of [{ width: 1440, height: 900 }, { width: 1366, height: 768 }]) {
    const run = roundFixture(), row = run.rounds.rows[0];
    // More worker details than the fixed-size panel can show: page them, never extend the frame.
    row.iterations[0].workers.push(...Array.from({ length: 8 }, (_, i) => ({ ...clone(row.iterations[0].workers[0]), worker: String(i + 2) })));
    const app = await openSystem({ runs: [run], viewport }); await view(app.page, 'rounds');
    const frame = await app.page.locator('.system-main').boundingBox();
    assert.equal(await app.page.locator('[data-round-item]').count(), 6);
    for (const name of ['workers', 'canisters', 'slices', 'limits']) {
      await detail(app.page, name); await fits(app.page);
      assert.deepEqual(await app.page.locator('.system-main').boundingBox(), frame);
      const chart = await app.page.locator('#system-round-detail-chart').boundingBox(), pager = await app.page.locator('.rounds-pager').boundingBox();
      assert.ok(chart.y + chart.height <= pager.y + 1, `${name} overlaps pager`);
      if (process.env.SYSTEM_UI_SCREENSHOT_DIR) {
        fs.mkdirSync(process.env.SYSTEM_UI_SCREENSHOT_DIR, { recursive: true });
        await app.page.screenshot({ path: path.join(process.env.SYSTEM_UI_SCREENSHOT_DIR, `fixture-rounds-${viewport.width}-${name}.png`) });
      }
    }
    assert.deepEqual(app.errors, []); await app.close();
  }
  const partial = roundFixture(); partial.rounds.configurations = {}; partial.rounds.rows[0].iterations = []; partial.rounds.rows[0].details_complete = false; partial.rounds.coverage.status = 'partial';
  const app = await openSystem({ runs: [partial] }); await view(app.page, 'rounds');
  assert.match(await app.page.locator('#system-cards').innerText(), /2\.022B \/ Unavailable/);
  assert.match(await app.page.locator('#system-round-detail-chart').innerText(), /Nested details unavailable/);
  assert.match(await app.page.locator('#system-rounds-coverage').innerText(), /partial/);
  assert.doesNotMatch(await app.page.locator('#system-cards').innerText(), /\/ 4B/);
  assert.deepEqual(app.errors, []); await app.close();
  const old = await openSystem(); await view(old.page, 'rounds');
  assert.match(await old.page.locator('#system-round-overview').innerText(), /Round details not captured/);
  assert.match(await old.page.locator('#system-cards').innerText(), /Not captured/);
  assert.deepEqual(old.errors, []); await old.close();
});

test('dirty-memory gate keeps measured zero, threshold proximity and unknown bytes distinct', async () => {
  const run = roundFixture(), source = clone(run.rounds.rows[0]);
  run.rounds.configurations['fixture-config'].max_heap_delta_per_iteration_bytes = '200000000';
  run.rounds.rows = [
    ['heap-zero', '0', false], ['heap-near', '190000000', false],
    ['heap-at', '200000000', true], ['heap-over', '220000000', true], ['heap-unknown', null, null],
  ].map(([id, heap, reached], index) => ({ ...clone(source), id, round: String(index + 20), heap_delta_bytes: heap, heap_delta_limit_reached: reached }));
  const app = await openSystem({ runs: [run], viewport: { width: 1366, height: 768 } });
  await view(app.page, 'rounds');
  for (const [id, state, text, width] of [
    ['heap-zero', 'measured', /0 B \/ 190\.73 MiB · 0%/, '0%'],
    ['heap-near', 'near', /95%/, '95%'],
    ['heap-at', 'reached', /100% · gate reached/, '100%'],
    ['heap-over', 'reached', /110% · gate reached/, '100%'],
    ['heap-unknown', 'unknown', /Unavailable \/ 190\.73 MiB/, '0%'],
  ]) {
    await app.page.locator(`[data-round-id="${id}"]`).click();
    await app.page.waitForFunction(() => !window.systemTraceViewer.state.pending);
    assert.equal(await app.page.locator('#system-round-heap-delta').getAttribute('data-state'), state);
    assert.match(await app.page.locator('#system-round-heap-value').innerText(), text);
    assert.equal(await app.page.locator('#system-round-heap-track i').evaluate(element => element.style.width), width);
    assert.match(await app.page.locator('#system-round-heap-delta').getAttribute('title'), /Cumulative across this round’s workers and iterations; checked between iterations/);
    await fits(app.page);
  }
  await app.page.locator('[data-round-id="heap-over"]').click();
  await app.page.waitForFunction(() => !window.systemTraceViewer.state.pending);
  await detail(app.page, 'limits');
  await app.page.locator('#system-round-page-next').click(); await app.page.locator('#system-round-page-next').click();
  assert.match(await app.page.locator('#system-round-detail-chart').innerText(), /200,000,000 bytes/);
  assert.doesNotMatch(await app.page.locator('#system-round-detail-chart').innerText(), /200,000,000 instructions/);
  assert.deepEqual(app.errors, []); await app.close();
});
