// Run with node --test test_viewer.cjs after installing Playwright. An existing
// installation/browser can be selected with PLAYWRIGHT_MODULE and CHROMIUM_PATH.
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const template = fs.readFileSync(path.join(__dirname, 'viewer.html'), 'utf8');
let browser;

before(async () => {
  browser = await chromium.launch({ headless: true,
    ...(process.env.CHROMIUM_PATH ? { executablePath: process.env.CHROMIUM_PATH } : {}),
    args: ['--no-sandbox'] });
});
after(async () => { if (browser) await browser.close(); });

const execution = (seq, extra = {}) => ({
  sequence_number: String(seq), api_type: 'update', function: 'canister_update run',
  call_context_id: '18446744073709551615', time_nanos: String(1792536000000000000n + BigInt(seq)),
  instructions: '1000000', page_access_instructions: '160000', wasm_memory_size: '65536',
  outcome: 'reply', message: null, accessed_pages: [['0', '12'], ['6000', '6008']],
  dirty_pages: [['1', '2']], dirty_pages_tracked: true, ...extra,
});

async function pageWith(data, viewport = { width: 1440, height: 1000 }, api) {
  const page = await browser.newPage({ viewport });
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.route('http://viewer.test/**', async (route) => {
    const url = new URL(route.request().url());
    if (url.pathname.startsWith('/api/')) {
      const result = await api(url, route.request());
      return route.fulfill({ contentType: 'application/json', body: JSON.stringify(result) });
    }
    const html = template.replace('<script type="application/json" id="trace-data">null</script>',
      `<script type="application/json" id="trace-data">${JSON.stringify(data).replace(/</g, '\\u003c')}</script>`);
    return route.fulfill({ contentType: 'text/html', body: html });
  });
  await page.goto('http://viewer.test/');
  await page.waitForFunction(() => !!window.memoryTraceViewer);
  return { page, errors };
}

async function showWorkspace(page, workspace) {
  await page.locator(`#workspace-tabs [data-workspace="${workspace}"]`).click();
  await page.evaluate(() => new Promise(requestAnimationFrame));
}
async function showDetails(page) {
  if (await page.locator('#inspector-btn').getAttribute('aria-expanded') === 'false') await page.locator('#inspector-btn').click();
  await page.locator('#inspector-tabs [data-inspector="details"]').click();
}

test('legacy numeric JSON keeps u64 counters, nanoseconds and wasm64 page addresses exact', async () => {
  const { page, errors } = await pageWith(null);
  const trace = { executions: [execution(0, { sequence_number: '18446744073709551614',
    instructions: '18446744073709551615', wasm_memory_size: '281474976710656',
    function: 'message "time_nanos":18446744073709551615',
    accessed_pages: [['281474976710655', '281474976710656']], dirty_pages: [] }),
    execution(1, { sequence_number: '18446744073709551615', instructions: '18446744073709551615' })] };
  // Emulate old serde JSON, including integers beyond Number.MAX_SAFE_INTEGER.
  const legacy = JSON.stringify(trace).replace(/"(\d+)"/g, '$1');
  await page.locator('#file-input').setInputFiles({ name: 'legacy.json', mimeType: 'application/json', buffer: Buffer.from(legacy) });
  await page.waitForFunction(() => !!window.memoryTraceViewer.model);
  await showDetails(page);
  assert.equal(await page.evaluate(() => window.memoryTraceViewer.model.execs[0].instr.toString()), '18446744073709551615');
  assert.equal(await page.evaluate(() => window.memoryTraceViewer.model.execs[0].cc), '18446744073709551615');
  assert.match(await page.locator('#kpis').innerText(), /36893488T/);
  assert.match(await page.locator('#details').innerText(), /18,446,744,073,709,551,614/);
  assert.equal(await page.evaluate(() => window.memoryTraceViewer.model.layout.slotOf.has(281474976710655)), true);
  assert.equal(await page.evaluate(() => window.memoryTraceViewer.model.execs[0].fn), trace.executions[0].function);
  const cell = await page.evaluate(() => {
    const canvas = document.getElementById('heap').getBoundingClientRect();
    const caption = document.querySelector('#heap-caps .group-cap:last-child').getBoundingClientRect();
    const size = canvas.width / window.memoryTraceViewer.state.cols;
    return { x: canvas.x + size / 2, y: caption.bottom + size / 2 };
  });
  await page.mouse.move(cell.x, cell.y);
  assert.match(await page.locator('#tooltip').innerText(), /0xffffffffffff0000 – 0x10000000000000000/);
  for (const mode of ['heat', 'cumulative', 'recency', 'execution']) await page.locator(`#mode-seg [data-mode="${mode}"]`).click();
  await page.locator('#metric-seg [data-metric="instructions"]').click();
  await showWorkspace(page, 'executions');
  await page.locator('#table-seg [data-table="executions"]').click();
  await page.locator('#table th').nth(4).click();
  assert.deepEqual(errors, []);
  await page.close();
});

test('execution changes, modes and long errors leave the memory viewport in place', async () => {
  const { page, errors } = await pageWith({ executions: [execution(0), execution(1, {
    function: 'long callback name '.repeat(40), api_type: 'reply callback', outcome: 'error',
    message: 'failure '.repeat(300), dirty_pages_tracked: false,
  })] });
  const before = await page.locator('#heap-wrap').boundingBox();
  for (const mode of ['heat', 'cumulative', 'recency', 'execution']) {
    await page.evaluate(() => window.memoryTraceViewer.selectPos(1));
    await page.locator(`#mode-seg [data-mode="${mode}"]`).click();
    const box = await page.locator('#heap-wrap').boundingBox();
    assert.deepEqual(box, before);
  }
  await page.locator('#zoom-large-btn').click();
  const zoomBox = await page.locator('#zoom-stage').boundingBox();
  await page.evaluate(() => window.memoryTraceViewer.selectPos(0));
  assert.deepEqual(await page.locator('#zoom-stage').boundingBox(), zoomBox);
  await page.locator('#zoom-close').click();
  assert.deepEqual(errors, []);
  await page.close();
});

test('mobile has no document overflow and still supports all heap modes', async () => {
  const { page, errors } = await pageWith({ executions: [execution(0)] }, { width: 390, height: 844 });
  for (const mode of ['heat', 'cumulative', 'recency', 'execution']) await page.locator(`#mode-seg [data-mode="${mode}"]`).click();
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
  await page.screenshot({ path: process.env.VIEWER_MOBILE_SCREENSHOT || '/tmp/pocketic-viewer-mobile.png', fullPage: true });
  assert.deepEqual(errors, []);
  await page.close();
});

test('profile ledger reconciles, ranks exclusive costs and drills into original blocks', async () => {
  const profile = { version: 1, blocks: [
    { block_id: '1', function_index: 7, body_offset: '4', end_body_offset: '12', operator_ordinal: '0', weight: '300000', entry_weight: '1', hits: '1', instructions: '300000' },
    { block_id: '2', function_index: 8, body_offset: '6', end_body_offset: '20', operator_ordinal: '2', weight: '400000', entry_weight: '1', hits: '1', instructions: '400000' },
  ], dynamic_charges: [{ function_index: 7, instructions: '100000', category: 'bulk_copy', events: '1' }],
    api_calls: [{ api: 'ic0.msg_reply', calls: '1', base_instructions: '1', byte_instructions: '2', direct_instructions: '3' }],
    ledger: { static_instructions: '700000', dynamic_instructions: '100000', api_instructions: '40000', heap_page_instructions: '160000',
      raw_instructions: '1000000', reported_instructions: '1000000', adjustment: '0', unexplained_instructions: '0', reconciled: true },
    truncated: false, limitations: [] };
  const modules = { ['a'.repeat(64)]: { module_sha256: Array(32).fill(0xaa), version: 1, operators: [{ origin_id: 4, function_index: 7, body_offset: '5', operator_ordinal: 2, weight: '2' }],
    blocks: [{ block_id: 1, origin_ids: [4] }] } };
  const { page, errors } = await pageWith({ modules, executions: [execution(0, { instruction_profile: profile, module_hash: 'a'.repeat(64), module_hash_kind: 'installed_uncompressed_sha256' }), execution(1)] });
  await showWorkspace(page, 'compute');
  assert.match(await page.locator('#profile-summary').innerText(), /1,000,000 IC instructions/);
  assert.match(await page.locator('#profile-summary').innerText(), /Reconciled/);
  assert.equal(await page.locator('#profile-table tbody tr').filter({ hasText: 'Runtime / unmapped fees' }).locator('td').last().innerText(), '200,000');
  await page.locator('#profile-table tbody tr').first().click();
  await page.locator('#profile-table tbody tr').first().click();
  assert.match(await page.locator('#profile-detail').innerText(), /including local declarations/);
  assert.match(await page.locator('#profile-detail').innerText(), /origin 4 · op 2 · body \+5 · weight 2/);
  const downloading = page.waitForEvent('download');
  await page.locator('#export-btn').click();
  const download = await downloading;
  const chunks = [];
  for await (const chunk of await download.createReadStream()) chunks.push(chunk);
  const exported = JSON.parse(Buffer.concat(chunks).toString());
  assert.deepEqual(exported.modules, modules);
  assert.equal(exported.executions[0].instructions, '1000000');
  assert.deepEqual(exported.executions[0].accessed_pages[0], ['0', '12']);
  await page.locator('#profile-seg [data-profile="apis"]').click();
  assert.match(await page.locator('#profile-table').innerText(), /ic0.msg_reply/);
  const timelineBox = await page.locator('#timeline').boundingBox();
  await page.evaluate(() => window.memoryTraceViewer.selectPos(1));
  assert.deepEqual(await page.locator('#timeline').boundingBox(), timelineBox);
  await page.evaluate(() => window.memoryTraceViewer.selectPos(0));
  assert.deepEqual(errors, []);
  await page.locator('#profile-seg [data-profile="functions"]').click();
  await page.evaluate(() => window.scrollTo(0, 0));
  await page.screenshot({ path: process.env.VIEWER_SCREENSHOT || '/tmp/pocketic-viewer-desktop.png', fullPage: true });
  await page.close();
});

test('truncated page details remain unknown while authoritative instruction totals remain visible', async () => {
  const { page, errors } = await pageWith({ truncated: true, executions: [execution(0, {
    detail_truncated: true, accessed_pages: [], dirty_pages: [],
  })] });
  await showDetails(page);
  assert.match(await page.locator('#details').innerText(), /detail omitted/);
  assert.match(await page.locator('#details').innerText(), /1,000,000/);
  assert.match(await page.locator('#heap-scale-note').innerText(), /details omitted/);
  assert.match(await page.locator('#kpis').innerText(), /page details incomplete/);
  await showWorkspace(page, 'executions');
  await page.locator('#table-seg [data-table="executions"]').click();
  assert.match(await page.locator('#table').innerText(), /omitted/);
  assert.deepEqual(errors, []);
  await page.close();
});

test('aborted DTS attempts show unavailable snapshots, exact identities and independent state disposition', async () => {
  const wide = '18446744073709551615';
  const attempt = { attempt_id: wide, status: 'aborted', slice_count: '1', total_round_instructions: '340282366920938463463374607431768211455',
    slices: [{ slice_index: '0', event: 'paused_dirty_page_copy', instructions: wide, instruction_kind: 'round_instructions' }],
    slice_details_truncated: false, memory_details_available: false, instructions_available: false };
  const logical = { [wide]: { identity: 'ingress:abc', kind: 'update', retry: false, message_id: 'abc',
    callback_id: null, parent_call_context_id: null, time_nanos: wide } };
  const { page, errors } = await pageWith({ logical_executions: logical, dropped_instructions_incomplete: true, executions: [
    execution(0, { attempt, outcome: 'aborted', instructions: '0', wasm_memory_size: '0', accessed_pages: [], dirty_pages: [],
      disposition: { logical_execution_id: wide, state: 'discarded', reason: 'paused attempt aborted' },
      instruction_profile: { ledger: { raw_instructions: '90', reported_instructions: '0', reconciled: false }, limitations: [] } }),
    execution(1, { disposition: { logical_execution_id: null, state: 'discarded', reason: 'query working copy' } }),
  ] });
  await showDetails(page);
  await showWorkspace(page, 'compute');
  assert.match(await page.locator('#details').innerText(), /snapshot unavailable/);
  assert.match(await page.locator('#details').innerText(), /counter unavailable/);
  assert.match(await page.locator('#details').innerText(), /18446744073709551615/);
  assert.match(await page.locator('#details').innerText(), /State disposition\s+discarded/);
  assert.match(await page.locator('#details').innerText(), /round_instructions/);
  assert.match(await page.locator('#profile-summary').innerText(), /Partial observer ledger/);
  if (!await page.locator('#profile-evidence').evaluate(element => element.open)) await page.locator('#profile-evidence > summary').click();
  assert.match(await page.locator('#profile-note').innerText(), /physical attempt was aborted/);
  assert.match(await page.locator('#heap-scale-note').innerText(), /memory snapshot unavailable/);
  assert.match(await page.locator('#kpis').innerText(), /omitted costs incomplete/);
  await page.locator('#filters-btn').click();
  await page.locator('#attempt-filter').fill(wide);
  assert.equal(await page.evaluate(() => window.memoryTraceViewer.state.view.length), 1);
  await page.locator('#attempt-filter').fill('');
  await page.locator('#outcome-filter').selectOption('aborted');
  assert.equal(await page.evaluate(() => window.memoryTraceViewer.state.view.length), 1);
  await page.locator('#outcome-filter').selectOption('');
  await page.evaluate(() => window.memoryTraceViewer.selectPos(1));
  assert.match(await page.locator('#details').innerText(), /Replied/);
  assert.match(await page.locator('#details').innerText(), /State disposition\s+discarded/);
  const downloading = page.waitForEvent('download'); await page.locator('#export-btn').click();
  const chunks = []; for await (const chunk of await (await downloading).createReadStream()) chunks.push(chunk);
  const exported = JSON.parse(Buffer.concat(chunks).toString());
  assert.deepEqual(exported.logical_executions, logical);
  assert.equal(exported.dropped_instructions_incomplete, true);
  assert.deepEqual(exported.executions[0].attempt, attempt);
  assert.deepEqual(errors, []);
  await page.close();
});

test('attempt-aware callbacks never infer a caller from a restored or reused call-context ID', async () => {
  const attempt = (id) => ({ attempt_id: String(id), status: 'completed', slice_count: '1', total_round_instructions: '10',
    slices: [{ slice_index: '0', event: 'finished', instructions: '10', instruction_kind: 'round_instructions' }],
    slice_details_truncated: false, memory_details_available: true, instructions_available: true });
  const { page, errors } = await pageWith({ executions: [
    execution(0, { function: 'canister_update earlier', attempt: attempt(1), call_context_id: '7' }),
    execution(1, { function: 'canister_update restored', attempt: attempt(2), call_context_id: '7' }),
    execution(2, { function: 'callback (table index 3)', api_type: 'reply callback', attempt: attempt(3), call_context_id: '7' }),
  ] });
  await showDetails(page);
  assert.equal(await page.evaluate(() => window.memoryTraceViewer.model.execs[2].label), 'callback (table index 3)');
  assert.equal(await page.evaluate(() => window.memoryTraceViewer.model.execs[2].origin), null);
  await page.evaluate(() => window.memoryTraceViewer.selectPos(2));
  assert.doesNotMatch(await page.locator('#details').innerText(), /↳|Legacy call-context grouping/);
  assert.match(await page.locator('#details').innerText(), /callback \(table index 3\)/);
  assert.deepEqual(errors, []);
  await page.close();
});

test('legacy reused call-context IDs attach callbacks to the latest observed initiator', async () => {
  const { page, errors } = await pageWith({ executions: [execution(0, { function: 'before restore' }),
    execution(1, { api_type: 'reply callback', function: 'old callback' }),
    execution(2, { function: 'after restore' }),
    execution(3, { api_type: 'reply callback', function: 'new callback' })] });
  assert.deepEqual(await page.evaluate(() => window.memoryTraceViewer.model.execs.map((e) => e.label)),
    ['before restore', 'before restore ↳ reply callback', 'after restore', 'after restore ↳ reply callback']);
  await page.evaluate(() => window.memoryTraceViewer.selectPos(3));
  assert.deepEqual(await page.evaluate(() => window.memoryTraceViewer.model.execs[3].callExecs), [2, 3]);
  assert.deepEqual(await page.evaluate(() => window.memoryTraceViewer.model.execs[1].callExecs), [0, 1]);
  assert.deepEqual(errors, []);
  await page.close();
});

test('composite query and replicated call-context IDs use independent namespaces', async () => {
  const { page, errors } = await pageWith({ executions: [execution(0, { function: 'update origin' }),
    execution(1, { api_type: 'composite query', function: 'query origin' }),
    execution(2, { api_type: 'reply callback', function: 'update reply' }),
    execution(3, { api_type: 'composite reply callback', function: 'query reply' })] });
  assert.deepEqual(await page.evaluate(() => window.memoryTraceViewer.model.execs.map((e) => e.label)),
    ['update origin', 'query origin', 'update origin ↳ reply callback', 'query origin ↳ composite reply callback']);
  assert.deepEqual(await page.evaluate(() => window.memoryTraceViewer.model.execs[2].callExecs), [0, 2]);
  assert.deepEqual(await page.evaluate(() => window.memoryTraceViewer.model.execs[3].callExecs), [1, 3]);
  assert.deepEqual(errors, []);
  await page.close();
});

test('recorded charge rules retain exact amounts, zero-cost decisions and source evidence', async () => {
  const chargeRules = {
    'stable.direct': { version: 1, id: 'stable.direct', title: 'Direct stable read path', charge_kind: 'decision',
      description: 'Copying from the PageMap still incurs the recorded API and heap destination charges.',
      condition: 'All requested OS-page granules are untouched.', formula: '0 additional path-selection instructions',
      tip: 'Compare overlapping ranges; this decision does not waive other recorded charges.',
      source: [{ file: 'rs/embedders/src/wasmtime_embedder/system_api/stable_memory.rs', symbol: 'stable_read_first_access', line: 30,
        code: 'if untouched { copy_from_page_map(); } // </script>', sha256: 'b'.repeat(64) }] },
    'heap.first': { version: 1, id: 'heap.first', title: 'Heap first access', charge_kind: 'debit',
      description: 'An observed page debit.', condition: 'First access to this aligned region in the execution.',
      formula: 'configured page fee × charged regions', tip: 'Reuse touched regions within one execution.', source: [] },
  };
  const profile = { version: 1, blocks: [], dynamic_charges: [], api_calls: [], limitations: [], truncated: false,
    rules: [{ rule_id: 'stable.direct', events: '18446744073709551615', instructions: '0' },
      { rule_id: 'heap.first', events: '1', instructions: '18446744073709551615' }],
    ledger: { raw_instructions: '18446744073709551615', reported_instructions: '18446744073709551615', adjustment: '0', unexplained_instructions: '0', reconciled: true } };
  const { page, errors } = await pageWith({ charge_rules: chargeRules, executions: [execution(0, { instruction_profile: profile })] });
  await showWorkspace(page, 'compute');
  const before = await page.locator('#timeline').evaluate((node) => node.getBoundingClientRect().top + scrollY);
  await page.locator('#profile-seg [data-profile="rules"]').click();
  const rows = page.locator('#profile-table tbody tr');
  assert.match(await rows.first().innerText(), /heap\.first/);
  assert.match(await rows.nth(1).innerText(), /18,446,744,073,709,551,615\s+0/);
  await rows.nth(1).click();
  assert.match(await page.locator('#profile-detail').innerText(), /18,446,744,073,709,551,615 events/);
  assert.match(await page.locator('#profile-detail').innerText(), /All requested OS-page granules are untouched/);
  assert.match(await page.locator('#profile-detail').innerText(), /does not waive other recorded charges/);
  assert.match(await page.locator('#profile-detail').innerText(), /stable_memory\.rs:stable_read_first_access:30/);
  await page.locator('#profile-detail summary').click();
  assert.match(await page.locator('#profile-detail pre').innerText(), /copy_from_page_map/);
  assert.match(await page.locator('#profile-detail').innerText(), /Source SHA-256: b{64}/);
  assert.ok((await page.locator('.profile-table').boundingBox()).height >= 60, 'ranked rules stay visible while source details are open');
  assert.equal(await page.locator('#timeline').evaluate((node) => node.getBoundingClientRect().top + scrollY), before);
  const downloading = page.waitForEvent('download');
  await page.locator('#export-btn').click();
  const chunks = [];
  for await (const chunk of await (await downloading).createReadStream()) chunks.push(chunk);
  const exported = JSON.parse(Buffer.concat(chunks).toString());
  assert.deepEqual(exported.charge_rules, chargeRules);
  assert.deepEqual(exported.executions[0].instruction_profile.rules, profile.rules);
  assert.deepEqual(errors, []);
  await page.evaluate(() => window.scrollTo(0, 0));
  await page.screenshot({ path: process.env.VIEWER_RULES_SCREENSHOT || '/tmp/pocketic-viewer-rules.png', fullPage: true });
  await page.close();
});

test('page origins retain exact fault PCs, strict operation evidence and unmapped helper locations', async () => {
  const pages = [{ memory: 'stable', region_index: '281474976710655', kind: 'access', instructions: '80000', native_pc: '18446744073709551615',
    module_offset: '9007199254740993', origin_id: 4, origin_evidence: 'native_fault_pc' },
    { memory: 'heap', region_index: '1', kind: 'dirty', instructions: '80000', native_pc: '18446744073709551614', module_offset: null,
      origin_id: null, origin_evidence: 'native_fault_pc_unmapped' },
    { memory: 'heap', region_index: '2', kind: 'access', instructions: '80000', native_pc: '18446744073709551613', module_offset: null,
      origin_id: 4, origin_evidence: 'exact_host_operation' }];
  const profile = { version: 1, blocks: [], dynamic_charges: [], api_calls: [], rules: [], page_charges: pages, page_details_truncated: true,
    ledger: { raw_instructions: '1000000', reported_instructions: '1000000', heap_page_instructions: '160000', stable_page_instructions: '80000',
      adjustment: '0', unexplained_instructions: '0', reconciled: true }, truncated: false, limitations: [] };
  const modules = { ['a'.repeat(64)]: { module_sha256: Array(32).fill(0xaa), operators: [{ origin_id: 4, function_index: 7, body_offset: '5', operator_ordinal: 2, weight: '2' }],
    instrumented_ranges: [{ start_offset: '9007199254740993', end_offset: '9007199254740994', origin_id: 4, kind: 'original_call', instrumented_function_index: 9 }],
    origin_map_truncated: true } };
  const { page, errors } = await pageWith({ modules, executions: [execution(0, { instruction_profile: profile, module_hash: 'a'.repeat(64), module_hash_kind: 'installed_uncompressed_sha256' })] });
  await showWorkspace(page, 'compute');
  const before = await page.locator('#timeline').evaluate((node) => node.getBoundingClientRect().top + scrollY);
  await page.locator('#profile-seg [data-profile="origins"]').click();
  assert.match(await page.locator('#profile-summary').innerText(), /Page detail 240,000 \/ 240,000; original origin mapped 160,000/);
  await page.locator('#profile-table tbody tr').first().click();
  const detail = await page.locator('#profile-detail').innerText();
  assert.match(detail, /Native fault PC: 0xffffffffffffffff/);
  assert.match(detail, /instrumented Wasm module-file offset: 0x20000000000001/);
  assert.match(detail, /\[0xffffffffffff0000, 0x10000000000000000\)/);
  assert.match(detail, /origin 4 · func\[7\] · body \+5 · op 2/);
  assert.match(detail, /Caller stack was not captured/);
  await page.locator('#profile-table tbody tr').nth(1).click();
  assert.match(await page.locator('#profile-detail').innerText(), /native_fault_pc_unmapped/);
  assert.match(await page.locator('#profile-detail').innerText(), /Original operation unmapped/);
  assert.doesNotMatch(await page.locator('#profile-detail').innerText(), /func\[7\]/);
  if (!await page.locator('#profile-evidence').evaluate(element => element.open)) await page.locator('#profile-evidence > summary').click();
  assert.match(await page.locator('#profile-note').innerText(), /Page-origin detail was truncated/);
  if (!await page.locator('#profile-evidence').evaluate(element => element.open)) await page.locator('#profile-evidence > summary').click();
  assert.match(await page.locator('#profile-note').innerText(), /origin map is incomplete/);
  assert.ok((await page.locator('.profile-table').boundingBox()).height >= 60);
  assert.equal(await page.locator('#timeline').evaluate((node) => node.getBoundingClientRect().top + scrollY), before);
  await page.evaluate(() => window.scrollTo(0, 0));
  await page.screenshot({ path: process.env.VIEWER_ORIGINS_SCREENSHOT || '/tmp/pocketic-viewer-origins.png', fullPage: true });
  const downloading = page.waitForEvent('download'); await page.locator('#export-btn').click();
  const chunks = []; for await (const chunk of await (await downloading).createReadStream()) chunks.push(chunk);
  const exported = JSON.parse(Buffer.concat(chunks).toString());
  assert.deepEqual(exported.executions[0].instruction_profile.page_charges, pages);
  assert.deepEqual(exported.modules, modules);
  assert.deepEqual(errors, []);
  await page.close();
});

test('function ranking attributes caller page fees after callee return and retains raw unmapped remainder', async () => {
  const charge = (origin_id, category, instructions, origin_evidence) => ({ stack_id: null, origin_id, category, instructions: String(instructions), events: '1', origin_evidence });
  const profile = { version: 1, blocks: [], dynamic_charges: [], api_calls: [], limitations: [], stacks: [],
    stack_charges: [charge(1, 'static_prepaid', 100, 'block'), charge(2, 'static_prepaid', 200, 'block'),
      charge(1, 'api', 30, 'exact_operation'), charge(2, 'bulk_length', 50, 'exact_operation'),
      charge(null, 'heap_access', 160000, 'unavailable'), charge(null, 'stable_access', 80000, 'unavailable'),
      charge(1, 'unknown_future_category', 70, 'exact_operation')],
    // The callee is function 9; after return the caller's own first touch is
    // proven by page origin 1. Never inherit the last callee block or stack.
    page_charges: [{ memory: 'heap', kind: 'access', region_index: '0', instructions: '80000', origin_id: 1, origin_evidence: 'native_fault_pc' },
      { memory: 'stable', kind: 'access', region_index: '2', instructions: '80000', origin_id: 2, origin_evidence: 'exact_host_operation' },
      { memory: 'heap', kind: 'access', region_index: '3', instructions: '80000', origin_id: null, origin_evidence: 'native_fault_pc_unmapped' }],
    ledger: { static_instructions: '300', dynamic_instructions: '50', api_instructions: '30', heap_page_instructions: '160000', stable_page_instructions: '80000',
      other_known_instructions: '70', raw_instructions: '240450', reported_instructions: '240000', adjustment: '-450', adjustment_reason: 'message_limit_clamp', unexplained_instructions: '0', reconciled: true } };
  const second = { ...profile, stack_charges: profile.stack_charges.filter((row) => row.origin_id === 1 && row.category !== 'unknown_future_category'),
    page_charges: profile.page_charges.slice(0, 1), ledger: { ...profile.ledger, static_instructions: '100', dynamic_instructions: '0', heap_page_instructions: '80000',
      stable_page_instructions: '0', other_known_instructions: '0', raw_instructions: '80130', reported_instructions: '80130', adjustment: '0' } };
  const partial = { ...profile, page_charges: profile.page_charges.slice(0, 2), page_details_truncated: true };
  const modules = { ['a'.repeat(64)]: { module_sha256: Array(32).fill(0xaa), operators: [{ origin_id: 1, function_index: 7, body_offset: '1', operator_ordinal: 0 }, { origin_id: 2, function_index: 9, body_offset: '2', operator_ordinal: 1 }] },
    ['b'.repeat(64)]: { module_sha256: Array(32).fill(0xbb), operators: [{ origin_id: 1, function_index: 11, body_offset: '3', operator_ordinal: 0 }] } };
  const { page, errors } = await pageWith({ modules, executions: [execution(0, { instructions: '240000', instruction_profile: profile, module_hash: 'a'.repeat(64), module_hash_kind: 'installed_uncompressed_sha256' }),
    execution(1, { instructions: '80130', instruction_profile: second, module_hash: 'b'.repeat(64), module_hash_kind: 'installed_uncompressed_sha256' }), execution(2, { instructions: '240000', instruction_profile: partial, module_hash: 'a'.repeat(64), module_hash_kind: 'installed_uncompressed_sha256' })] });
  await showWorkspace(page, 'compute');
  const row = (name) => page.locator('#profile-table tbody tr').filter({ hasText: name });
  assert.deepEqual(await row('func[7]').locator('td').allInnerTexts(), ['func[7]', '100', '30', '80,000', '0', '80,130']);
  assert.deepEqual(await row('func[9]').locator('td').allInnerTexts(), ['func[9]', '200', '50', '0', '80,000', '80,250']);
  assert.equal(await row('Runtime / unmapped fees').locator('td').last().innerText(), '70');
  assert.equal(await row('Identified budget adjustment').locator('td').last().innerText(), '-450');
  assert.equal(await row('Reported execution total').locator('td').last().innerText(), '240,000');
  const additive = await page.locator('#profile-table tbody tr').evaluateAll((rows) => rows.slice(0, -3).reduce((sum, row) => sum + Number(row.lastElementChild.textContent.replaceAll(',', '')), 0));
  assert.equal(additive, 240450);
  await page.evaluate(() => window.memoryTraceViewer.selectPos(1));
  assert.equal(await row('func[11]').locator('td').last().innerText(), '80,130');
  assert.equal(await row('func[7]').count(), 0);
  await page.evaluate(() => window.memoryTraceViewer.selectPos(2));
  assert.equal(await row('Runtime / unmapped / omitted detail').locator('td').last().innerText(), '80,070');
  if (!await page.locator('#profile-evidence').evaluate(element => element.open)) await page.locator('#profile-evidence > summary').click();
  assert.match(await page.locator('#profile-note').innerText(), /Page-origin detail was truncated/);
  assert.deepEqual(errors, []);
  await page.close();
});

test('module origin-map limits and unavailable dictionaries are reported separately from execution stack limits', async () => {
  const base = { version: 1, blocks: [], dynamic_charges: [], api_calls: [], rules: [], limitations: [], truncated: false,
    stack_details_truncated: false, module_origin_map_truncated: false, module_origin_map_unavailable: false,
    stacks: [{ stack_id: 0, truncated: false, frames: [{ instrumented_function_index: 1, function_index: 0, origin_id: 0 }] }],
    stack_charges: [{ stack_id: 0, origin_id: 0, category: 'static_prepaid', events: '1', instructions: '100', origin_evidence: 'block' }],
    ledger: { raw_instructions: '100', reported_instructions: '100', adjustment: '0', unexplained_instructions: '0', reconciled: true } };
  const profiles = [{ ...base, module_origin_map_truncated: true }, { ...base, module_origin_map_unavailable: true },
    { ...base, stack_details_truncated: true }];
  const hash = 'a'.repeat(64);
  const modules = { [hash]: { module_sha256: Array(32).fill(0xaa), origin_map_truncated: false,
    operators: [{ origin_id: 0, function_index: 0, body_offset: '1', operator_ordinal: 0 }] } };
  const { page, errors } = await pageWith({ modules, executions: profiles.map((instruction_profile, index) =>
    execution(index, { instructions: '100', instruction_profile, module_hash: hash, module_hash_kind: 'installed_uncompressed_sha256' })) });
  await showWorkspace(page, 'compute');
  await page.locator('#profile-seg [data-profile="paths"]').click();
  await page.locator('#profile-evidence > summary').click();
  let note = await page.locator('#profile-note').innerText();
  assert.match(note, /module's final instrumented origin map is incomplete/);
  assert.match(note, /independent of the number of captured executions or stack depth/);
  assert.doesNotMatch(note, /Call-path detail was truncated/);
  await page.evaluate(() => window.memoryTraceViewer.selectPos(1));
  note = await page.locator('#profile-note').innerText();
  assert.match(note, /module origin map is unavailable/);
  assert.doesNotMatch(note, /Call-path detail was truncated|origin map is incomplete/);
  await page.evaluate(() => window.memoryTraceViewer.selectPos(2));
  note = await page.locator('#profile-note').innerText();
  assert.match(note, /Call-path detail was truncated/);
  assert.doesNotMatch(note, /module origin map is unavailable|origin map is incomplete/);
  const downloading = page.waitForEvent('download'); await page.locator('#export-btn').click();
  const chunks = []; for await (const chunk of await (await downloading).createReadStream()) chunks.push(chunk);
  const exported = JSON.parse(Buffer.concat(chunks).toString());
  assert.deepEqual(exported.executions.map((entry) => ({
    map: entry.instruction_profile.module_origin_map_truncated,
    unavailable: entry.instruction_profile.module_origin_map_unavailable,
    stack: entry.instruction_profile.stack_details_truncated,
  })), [{ map: true, unavailable: false, stack: false }, { map: false, unavailable: true, stack: false },
    { map: false, unavailable: false, stack: true }]);
  assert.deepEqual(errors, []);
  await page.close();
});

test('weighted call paths export root-to-leaf IC charges with execution-local stack IDs and no invented time', async () => {
  const profile = { version: 1, blocks: [], dynamic_charges: [], api_calls: [], rules: [], truncated: false, limitations: [], stack_details_truncated: true,
    stacks: [{ stack_id: 0, truncated: false, frames: [{ instrumented_function_index: 9, function_index: 7, origin_id: 4, body_offset: '5', module_offset: '100' },
      { instrumented_function_index: 5, function_index: 3, origin_id: 3, body_offset: '10', module_offset: '80' }] },
      { stack_id: 1, truncated: true, frames: [{ instrumented_function_index: 99, function_index: null, module_offset: '200', synthetic_kind: 'stable_api_replacement' }] }],
    stack_charges: [{ stack_id: 0, origin_id: 4, category: 'static_prepaid', api: null, events: '3', instructions: '600', origin_evidence: 'block' },
      { stack_id: 1, origin_id: 4, category: 'api', api: 'stable64_read', events: '1', instructions: '200', origin_evidence: 'exact_operation' },
      { stack_id: null, origin_id: null, category: 'heap_dirty', api: null, events: '1', instructions: '100', origin_evidence: 'unavailable' }],
    ledger: { raw_instructions: '1000', reported_instructions: '1000', adjustment: '0', unexplained_instructions: '0', reconciled: true } };
  const second = { ...profile, stacks: [{ stack_id: 0, truncated: false, frames: [{ instrumented_function_index: 12, function_index: 10, origin_id: 10, body_offset: '2' },
    { instrumented_function_index: 11, function_index: 8, origin_id: 8, body_offset: '1' }] }], stack_charges: [{ ...profile.stack_charges[0], origin_id: 10, instructions: '400' }],
    ledger: { ...profile.ledger, raw_instructions: '400', reported_instructions: '400' } };
  const modules = { ['a'.repeat(64)]: { module_sha256: Array(32).fill(0xaa), operators: [
    { origin_id: 4, function_index: 7, body_offset: '5', operator_ordinal: 2 }, { origin_id: 3, function_index: 3, body_offset: '10', operator_ordinal: 1 }] },
    ['b'.repeat(64)]: { module_sha256: Array(32).fill(0xbb), operators: [
      { origin_id: 10, function_index: 10, body_offset: '2', operator_ordinal: 1 }, { origin_id: 8, function_index: 8, body_offset: '1', operator_ordinal: 0 }] } };
  const { page, errors } = await pageWith({ modules, executions: [execution(0, { instructions: '1000', instruction_profile: profile, module_hash: 'a'.repeat(64), module_hash_kind: 'installed_uncompressed_sha256' }),
    execution(1, { instructions: '400', instruction_profile: second, module_hash: 'b'.repeat(64), module_hash_kind: 'installed_uncompressed_sha256' })] });
  await showWorkspace(page, 'compute');
  await page.locator('#profile-seg [data-profile="paths"]').click();
  await page.locator('#profile-table tbody tr').first().click();
  const detail = await page.locator('#profile-detail').innerText();
  const physicalFrames = detail.slice(detail.indexOf('Stack #0'));
  assert.ok(physicalFrames.indexOf('func[3]') < physicalFrames.indexOf('func[7]'));
  assert.match(detail, /physical Wasm frames, root → leaf/);
  if (!await page.locator('#profile-evidence').evaluate(element => element.open)) await page.locator('#profile-evidence > summary').click();
  assert.match(await page.locator('#profile-note').innerText(), /Call-path detail was truncated/);
  assert.ok((await page.locator('.profile-table').boundingBox()).height >= 60);
  await page.evaluate(() => window.scrollTo(0, 0));
  await page.screenshot({ path: process.env.VIEWER_PATHS_SCREENSHOT || '/tmp/pocketic-viewer-call-paths.png', fullPage: true });
  const downloadJson = async () => {
    const downloading = page.waitForEvent('download'); await page.getByRole('button', { name: /Export (range )?stacks/ }).click();
    const chunks = []; for await (const chunk of await (await downloading).createReadStream()) chunks.push(chunk);
    return JSON.parse(Buffer.concat(chunks).toString());
  };
  const single = await downloadJson();
  assert.equal(single.profiles[0].unit, 'none'); assert.match(single.profiles[0].name, /IC instructions/);
  assert.deepEqual(single.profiles[0].weights, [600, 200, 100, 100]);
  assert.equal(single.profiles[0].endValue, 1000);
  const names = single.profiles[0].samples[0].map((index) => single.shared.frames[index].name);
  assert.deepEqual(names, ['func[3] · body +10', 'func[7] · body +5']);
  assert.equal(single.shared.frames[single.profiles[0].samples[1][0]].name, '[Outer frames omitted]');
  assert.equal(single.shared.frames[single.profiles[0].samples[2][0]].name, 'Runtime / unavailable call path');
  await page.evaluate(() => window.memoryTraceViewer.setRange([0, 1]));
  const ranged = await downloadJson();
  assert.equal(ranged.profiles.length, 2);
  assert.deepEqual(ranged.profiles[1].weights, [400]);
  assert.deepEqual(ranged.profiles[1].samples[0].map((index) => ranged.shared.frames[index].name), ['func[8] · body +1', 'func[10] · body +2']);
  assert.match(ranged.profiles[1].name, /execution #1/);
  assert.deepEqual(errors, []);
  await page.close();
});

test('mismatched module dictionaries and unsupported identities remain unmapped in origins, rankings and stack exports', async () => {
  const profile = { version: 1, blocks: [], dynamic_charges: [], api_calls: [], limitations: [],
    page_charges: [{ memory: 'heap', kind: 'access', region_index: '0', instructions: '80000', origin_id: 1,
      native_pc: '99', module_offset: '100', origin_evidence: 'native_fault_pc' }],
    stacks: [{ stack_id: 0, frames: [{ instrumented_function_index: 9, function_index: 7, origin_id: 1,
      module_offset: '100', body_offset: '5', operator_ordinal: 2 }], truncated: false }],
    stack_charges: [{ stack_id: 0, origin_id: 1, category: 'static_prepaid', instructions: '100', events: '1', origin_evidence: 'block' }],
    ledger: { raw_instructions: '80100', reported_instructions: '80100', heap_page_instructions: '80000',
      static_instructions: '100', adjustment: '0', unexplained_instructions: '0', reconciled: true } };
  const dictionary = { module_sha256: Array(32).fill(0xbb), operators: [{ origin_id: 1, function_index: 7, body_offset: '5', operator_ordinal: 2 }] };
  const modules = { ['a'.repeat(64)]: dictionary, ['b'.repeat(64)]: dictionary };
  const { page, errors } = await pageWith({ modules, executions: [
    execution(0, { instruction_profile: profile, module_hash: 'a'.repeat(64), module_hash_kind: 'installed_uncompressed_sha256' }),
    execution(1, { instruction_profile: profile, module_hash: 'b'.repeat(64), module_hash_kind: 'installed_compressed_sha256' }),
    execution(2, { instruction_profile: profile, module_hash: 'b'.repeat(64) }),
    execution(3, { instruction_profile: { ...profile, stack_charges: [], stacks: [], page_charges: [],
      blocks: [{ block_id: 1, function_index: 7, body_offset: '5', end_body_offset: '8', operator_ordinal: 2,
        entry_weight: '1', hits: '1', weight: '100', instructions: '100' }] }, module_hash: 'a'.repeat(64), module_hash_kind: 'installed_uncompressed_sha256' }),
  ] });
  await showWorkspace(page, 'compute');
  for (let position = 0; position < 3; position++) {
    await page.evaluate((index) => window.memoryTraceViewer.selectPos(index), position);
    await page.locator('#profile-seg [data-profile="functions"]').click();
    assert.equal(await page.locator('#profile-table tbody tr').filter({ hasText: 'func[7]' }).count(), 0);
    if (!await page.locator('#profile-evidence').evaluate(element => element.open)) await page.locator('#profile-evidence > summary').click();
  assert.match(await page.locator('#profile-note').innerText(), position === 0 ? /dictionary SHA-256 does not match/ : /identity is not installed_uncompressed_sha256/);
    await page.locator('#profile-seg [data-profile="origins"]').click();
    assert.match(await page.locator('#profile-summary').innerText(), /original origin mapped 0/);
    await page.locator('#profile-table tbody tr').first().click();
    assert.match(await page.locator('#profile-detail').innerText(), /original operation unmapped/);
    assert.doesNotMatch(await page.locator('#profile-detail').innerText(), /func\[7\]|body \+5/);
    await page.locator('#profile-seg [data-profile="paths"]').click();
    await page.locator('#profile-table tbody tr').first().click();
    assert.match(await page.locator('#profile-detail').innerText(), /Unmapped instrumented func\[9\]/);
    assert.doesNotMatch(await page.locator('#profile-detail').innerText(), /func\[7\]|original body \+5/);
    const downloading = page.waitForEvent('download');
    await page.getByRole('button', { name: 'Export stacks' }).click();
    const chunks = []; for await (const chunk of await (await downloading).createReadStream()) chunks.push(chunk);
    const exported = JSON.parse(Buffer.concat(chunks).toString());
    assert.equal(exported.shared.frames[exported.profiles[0].samples[0][0]].name, 'Unmapped instrumented func[9]');
  }
  await page.evaluate(() => window.memoryTraceViewer.selectPos(3));
  await page.locator('#profile-seg [data-profile="functions"]').click();
  assert.equal(await page.locator('#profile-table tbody tr').filter({ hasText: 'func[7]' }).locator('td').last().innerText(), '100');
  if (!await page.locator('#profile-evidence').evaluate(element => element.open)) await page.locator('#profile-evidence > summary').click();
  assert.match(await page.locator('#profile-note').innerText(), /Legacy function and block coordinates are recorded metadata, unverified/);
  await page.locator('#profile-seg [data-profile="blocks"]').click();
  await page.locator('#profile-table tbody tr').first().click();
  assert.match(await page.locator('#profile-detail').innerText(), /Recorded function 7 \(legacy metadata, unverified\)/);
  assert.doesNotMatch(await page.locator('#profile-detail').innerText(), /Original operators/);
  assert.deepEqual(errors, []);
  await page.close();
});

test('Speedscope refuses unsafe weights while raw JSON keeps the exact charge', async () => {
  const wide = '9007199254740992';
  const profile = { version: 1, blocks: [], dynamic_charges: [], api_calls: [], stacks: [], limitations: [],
    stack_charges: [{ stack_id: null, origin_id: null, category: 'static_prepaid', events: '1', instructions: wide, origin_evidence: 'unavailable' }],
    ledger: { raw_instructions: wide, reported_instructions: wide, adjustment: '0', unexplained_instructions: '0', reconciled: true } };
  const { page, errors } = await pageWith({ executions: [execution(0, { instructions: wide, instruction_profile: profile })] });
  await showWorkspace(page, 'compute');
  let downloads = 0; page.on('download', () => downloads++);
  await page.locator('#profile-seg [data-profile="paths"]').click();
  await page.getByRole('button', { name: 'Export stacks' }).click();
  assert.match(await page.locator('#notice-text').innerText(), /exceeds JavaScript's exact integer range/);
  assert.equal(downloads, 0);
  const downloading = page.waitForEvent('download'); await page.locator('#export-btn').click();
  const chunks = []; for await (const chunk of await (await downloading).createReadStream()) chunks.push(chunk);
  assert.equal(JSON.parse(Buffer.concat(chunks).toString()).executions[0].instruction_profile.stack_charges[0].instructions, wide);
  assert.deepEqual(errors, []);
  await page.close();
});

test('Speedscope rejects unsafe combined range weights and unprofiled executions in the selected window', async () => {
  const weight = '4503599627370496';
  const profile = { version: 1, blocks: [], dynamic_charges: [], api_calls: [], stacks: [], limitations: [],
    stack_charges: [{ stack_id: null, origin_id: null, category: 'static_prepaid', events: '1', instructions: weight, origin_evidence: 'unavailable' }],
    ledger: { raw_instructions: weight, reported_instructions: weight, adjustment: '0', unexplained_instructions: '0', reconciled: true } };
  const { page, errors } = await pageWith({ executions: [execution(0, { instructions: weight, instruction_profile: profile }),
    execution(1, { instructions: weight, instruction_profile: profile }), execution(2)] });
  await showWorkspace(page, 'compute');
  await page.locator('#profile-seg [data-profile="paths"]').click();
  await page.evaluate(() => window.memoryTraceViewer.setRange([0, 1]));
  await page.getByRole('button', { name: 'Export range stacks' }).click();
  assert.match(await page.locator('#notice-text').innerText(), /exceeds JavaScript's exact integer range/);
  await page.evaluate(() => window.memoryTraceViewer.setRange([1, 2]));
  await page.getByRole('button', { name: 'Export range stacks' }).click();
  assert.match(await page.locator('#notice-text').innerText(), /some selected executions have no charge profile/);
  assert.deepEqual(errors, []);
  await page.close();
});

test('host costs keep units, shared subnet work, refunds and reservations separate', async () => {
  const event = (seq, unit, kind, amount, extra = {}) => ({ sequence_number: String(seq), rule_id: unit + '-' + kind,
    unit, kind, amount: String(amount), description: 'Observed host accounting', ...extra });
  const costs = [event(1, 'cycles', 'prepayment', 100, { nominal_cycles: '200' }), event(2, 'cycles', 'refund', 30, { nominal_cycles: '60' }),
    event(3, 'cycles', 'debit', 5, { nominal_cycles: '10', details: { reason: 'recorded charge' } }),
    event(4, 'cycles', 'reservation', (1n << 128n) - 1n), event(5, 'cycles', 'release', 9999), event(6, 'cycles', 'transfer', 123),
    event(7, 'round_instructions', 'debit', 2000000), event(8, 'execution_instructions', 'debit', 17), event(9, 'query_graph_instructions', 'debit', 50000000)];
  const shared = [event(10, 'round_instructions', 'debit', 12000)];
  const { page, errors } = await pageWith({ executions: [execution(0)], runtime_costs: costs, subnet_runtime_costs: shared,
    last_runtime_cost_sequence_number: '10', runtime_costs_truncated: true,
    runtime_configurations: { 'subnet-a': { 'scheduler.max_instructions_per_message': '5000000000', cycles_charge_disabled: 'true' } } });
  await showWorkspace(page, 'compute');
  await page.locator('#profile-seg [data-profile="host"]').click();
  assert.match(await page.locator('#profile-summary').innerText(), /Net booked canister cycles: 75/);
  assert.match(await page.locator('#profile-summary').innerText(), /Nominal net cycles: 150/);
  const table = await page.locator('#profile-table').innerText();
  assert.match(table, /Subnet \(shared\)/);
  for (const unit of ['cycles', 'round_instructions', 'execution_instructions', 'query_graph_instructions']) assert.match(table, new RegExp(unit));
  assert.match(table, /340,282,366,920,938,463,463,374,607,431,768,211,455/);
  if (!await page.locator('#profile-evidence').evaluate(element => element.open)) await page.locator('#profile-evidence > summary').click();
  assert.match(await page.locator('#profile-note').innerText(), /Event detail was truncated/);
  assert.match(await page.locator('#kpis').innerText(), /1M/);
  await page.evaluate(() => window.scrollTo(0, 0));
  await page.screenshot({ path: process.env.VIEWER_HOST_SCREENSHOT || '/tmp/pocketic-viewer-host-costs.png', fullPage: true });
  // Compute detail tabs must leave the Memory workspace in the same place
  // when returning to it; both views share a fixed viewport.
  const memoryBox = () => page.locator('#heap-wrap').evaluate((element) => {
    const box = element.getBoundingClientRect();
    return { x: box.x + scrollX, y: box.y + scrollY, width: box.width, height: box.height };
  });
  await showWorkspace(page, 'memory');
  const memory = await memoryBox();
  await showWorkspace(page, 'compute');
  await page.locator('#profile-seg [data-profile="limits"]').click();
  assert.match(await page.locator('#profile-table').innerText(), /scheduler\.max_instructions_per_message/);
  assert.match(await page.locator('#profile-table').innerText(), /5000000000/);
  await showWorkspace(page, 'memory');
  assert.deepEqual(await memoryBox(), memory);
  await showWorkspace(page, 'compute');
  const downloading = page.waitForEvent('download');
  await page.locator('#export-btn').click();
  const chunks = [];
  for await (const chunk of await (await downloading).createReadStream()) chunks.push(chunk);
  const exported = JSON.parse(Buffer.concat(chunks).toString());
  assert.deepEqual(exported.runtime_costs, costs);
  assert.deepEqual(exported.subnet_runtime_costs, shared);
  assert.equal(exported.last_runtime_cost_sequence_number, '10');
  assert.equal(exported.runtime_configurations['subnet-a'].cycles_charge_disabled, 'true');
  assert.deepEqual(errors, []);
  await page.close();
});

test('host-only traces show nominal prices separately when actual cycle charging is disabled', async () => {
  const { page, errors } = await pageWith({ executions: [], runtime_costs: [],
    runtime_cost_totals: [{ rule_id: 'execution_fee', unit: 'cycles', kind: 'prepayment', events: '1', amount: '0', nominal_cycles: '2500' },
      { rule_id: 'execution_refund', unit: 'cycles', kind: 'refund', events: '1', amount: '0', nominal_cycles: '500' }],
    runtime_costs_truncated: true, last_runtime_cost_sequence_number: '4' });
  await showWorkspace(page, 'compute');
  assert.equal(await page.locator('#content').isVisible(), true);
  assert.match(await page.locator('#profile-summary').innerText(), /Net booked canister cycles: 0/);
  assert.match(await page.locator('#profile-summary').innerText(), /Nominal net cycles: 2,000/);
  assert.match(await page.locator('#profile-table').innerText(), /prepayment/);
  assert.deepEqual(errors, []);
  await page.close();
});

test('incomplete host totals label signed nets as partial known amounts and preserve independent scope flags', async () => {
  const { page, errors } = await pageWith({ executions: [], runtime_costs: [], runtime_costs_truncated: true,
    runtime_cost_totals_incomplete: true, subnet_runtime_cost_totals_incomplete: true,
    runtime_cost_totals: [{ rule_id: 'fee', unit: 'cycles', kind: 'debit', events: '1', amount: '5', nominal_cycles: '50' },
      { rule_id: 'refund', unit: 'cycles', kind: 'refund', events: '1', amount: '9', nominal_cycles: '90' }],
    subnet_runtime_cost_totals: [{ rule_id: 'round', unit: 'round_instructions', kind: 'debit', events: '1', amount: '12000', nominal_cycles: '0' }],
    last_runtime_cost_sequence_number: '8' });
  await showWorkspace(page, 'compute');
  assert.match(await page.locator('#profile-summary').innerText(), /partial known totals/);
  assert.match(await page.locator('#profile-summary').innerText(), /Partial known net canister cycles: -4/);
  assert.match(await page.locator('#profile-summary').innerText(), /Partial known nominal net cycles: -40/);
  if (!await page.locator('#profile-evidence').evaluate(element => element.open)) await page.locator('#profile-evidence > summary').click();
  assert.match(await page.locator('#profile-note').innerText(), /Canister totals are incomplete/);
  if (!await page.locator('#profile-evidence').evaluate(element => element.open)) await page.locator('#profile-evidence > summary').click();
  assert.match(await page.locator('#profile-note').innerText(), /Shared subnet totals are incomplete/);
  assert.doesNotMatch(await page.locator('#profile-note').innerText(), /accounting totals still include observed operations/);
  assert.match(await page.locator('#profile-table').innerText(), /Subnet \(shared\) · partial known/);
  const downloading = page.waitForEvent('download');
  await page.locator('#export-btn').click();
  const chunks = [];
  for await (const chunk of await (await downloading).createReadStream()) chunks.push(chunk);
  const exported = JSON.parse(Buffer.concat(chunks).toString());
  assert.equal(exported.runtime_cost_totals_incomplete, true);
  assert.equal(exported.subnet_runtime_cost_totals_incomplete, true);
  assert.deepEqual(errors, []);
  await page.close();

  const empty = await pageWith({ executions: [], runtime_cost_totals_incomplete: false, subnet_runtime_cost_totals_incomplete: true });
  await showWorkspace(empty.page, 'compute');
  assert.equal(await empty.page.locator('#content').isVisible(), true);
  assert.match(await empty.page.locator('#profile-summary').innerText(), /Net booked canister cycles: 0/);
  assert.match(await empty.page.locator('#profile-table').innerText(), /no known accounting rows/);
  assert.deepEqual(empty.errors, []);
  await empty.page.close();
});

test('dirty page ranges may span adjacent accessed ranges', async () => {
  const { page, errors } = await pageWith({ executions: [execution(0, { accessed_pages: [[1, 3], [3, 6]], dirty_pages: [[2, 5]] })] });
  assert.equal(await page.evaluate(() => window.memoryTraceViewer.model.execs[0].nDirty), 3);
  assert.equal(await page.locator('#notice').isVisible(), false);
  assert.deepEqual(errors, []);
  await page.close();
});

test('live host costs use an independent exact cursor and clear guarded snapshots across resets', async () => {
  const first = 9007199254740993n;
  let generation = '1', cleared = false;
  let costs = [{ sequence_number: String(first), rule_id: 'fee', unit: 'cycles', kind: 'prepayment', amount: '100', nominal_cycles: '200' },
    { sequence_number: String(first + 1n), rule_id: 'all_canisters', unit: 'round_instructions', kind: 'debit', amount: '12000', subnet_id: 'subnet-a' },
    { sequence_number: String(first + 2n), rule_id: 'fee', unit: 'cycles', kind: 'refund', amount: '30', nominal_cycles: '60' }];
  const cursors = [], clearBodies = [];
  const identity = { server_generation: 'server-a', server_binary_hash: 'binary-a' };
  const api = async (url, request) => {
    if (url.pathname === '/api/traces') return { ...identity, instances: [{ instance_id: 0, deleted: false, canisters: [{ canister_id: 'aaaaa-aa', tracing: true,
      executions: '1', first_sequence_number: '0', last_sequence_number: '0' }] }] };
    if (url.pathname.endsWith('/clear')) {
      clearBodies.push(JSON.parse(request.postData())); generation = '2'; costs = []; cleared = true;
      return { ...identity, tracing: true };
    }
    if (url.pathname.endsWith('/runtime-costs')) {
      const after = url.searchParams.get('after'); cursors.push(after);
      const matching = costs.filter((event) => after == null || BigInt(event.sequence_number) > BigInt(after));
      const listed = matching.slice(0, 1);
      return { ...identity, tracing: true, trace_generation: generation,
        runtime_costs: listed.filter((event) => !event.subnet_id), subnet_runtime_costs: listed.filter((event) => event.subnet_id),
        runtime_cost_totals: costs.filter((event) => !event.subnet_id).map((event) => ({ ...event, events: '1' })),
        subnet_runtime_cost_totals: costs.filter((event) => event.subnet_id).map((event) => ({ ...event, events: '1' })),
        runtime_configurations: { 'subnet-a': { scheduler_round_overhead: '12000' } },
        runtime_cost_totals_incomplete: !cleared, subnet_runtime_cost_totals_incomplete: !cleared,
        last_runtime_cost_sequence_number: costs.length ? costs.at(-1).sequence_number : null,
        next_after: listed.length ? listed.at(-1).sequence_number : after,
        more: matching.length > listed.length };
    }
    return { ...identity, tracing: true, trace_generation: generation, page_size: 65536,
      first_sequence_number: '0', last_sequence_number: '0', executions: url.searchParams.has('after') ? [] : [execution(0, { function: cleared ? 'after clear' : 'before clear' })], more: false };
  };
  const { page, errors } = await pageWith({ live: { api: '/api' } }, undefined, api);
  await page.waitForFunction(() => window.memoryTraceViewer.model?.runtimeCosts.length === 2 && window.memoryTraceViewer.model?.subnetRuntimeCosts.length === 1);
  assert.deepEqual(cursors.slice(0, 3), [null, String(first), String(first + 1n)]);
  assert.equal(await page.evaluate(() => window.memoryTraceViewer.live.after.toString()), '0');
  assert.equal(await page.evaluate(() => window.memoryTraceViewer.live.runtimeAfter), String(first + 2n));
  assert.match(await page.locator('#live-info').innerText(), /accounting totals incomplete/);
  await page.locator('#clear-btn').click(); await page.locator('#clear-btn').click();
  await page.waitForFunction(() => window.memoryTraceViewer.model?.execs[0]?.fn === 'after clear' && window.memoryTraceViewer.live.runtimeMetadata?.trace_generation === '2');
  assert.equal(clearBodies[0].expected_last_runtime_cost_sequence_number, String(first + 2n));
  assert.equal(clearBodies[0].last_sequence_number, '0');
  assert.equal(await page.evaluate(() => window.memoryTraceViewer.model.runtimeCosts.length), 0);
  assert.equal(await page.evaluate(() => window.memoryTraceViewer.live.runtimeAfter), null);
  assert.equal(await page.evaluate(() => window.memoryTraceViewer.model.runtimeCostTotalsIncomplete), false);
  assert.equal(await page.evaluate(() => window.memoryTraceViewer.model.subnetRuntimeCostTotalsIncomplete), false);
  assert.doesNotMatch(await page.locator('#live-info').innerText(), /totals incomplete/);
  assert.deepEqual(errors, []);
  await page.close();
});

test('host aggregation continues after memory detail stops and the stop control stops both', async () => {
  let hostRecording = true;
  const costs = [{ sequence_number: '0', rule_id: 'host_fee', unit: 'cycles', kind: 'debit', amount: '5' }];
  const controls = [];
  const identity = { server_generation: 'server-a', server_binary_hash: 'binary-a' };
  const api = async (url) => {
    if (url.pathname === '/api/traces') return { ...identity, instances: [{ instance_id: 0, deleted: false, canisters: [{ canister_id: 'aaaaa-aa',
      tracing: false, runtime_costs_recording: hostRecording, executions: '1', first_sequence_number: '0', last_sequence_number: '0' }] }] };
    if (url.pathname.endsWith('/stop')) { controls.push('stop'); hostRecording = false; return { tracing: false, runtime_costs_recording: false }; }
    if (url.pathname.endsWith('/start')) { controls.push('start'); return { tracing: false }; }
    if (url.pathname.endsWith('/runtime-costs')) {
      const after = url.searchParams.get('after');
      return { ...identity, tracing: false, runtime_costs_recording: hostRecording, trace_generation: '1',
        runtime_costs: costs.filter((event) => after == null || BigInt(event.sequence_number) > BigInt(after)), subnet_runtime_costs: [],
        runtime_cost_totals: [{ rule_id: 'host_fee', unit: 'cycles', kind: 'debit', events: String(costs.length), amount: String(costs.length * 5), nominal_cycles: '0' }],
        last_runtime_cost_sequence_number: costs.at(-1).sequence_number, next_after: costs.at(-1).sequence_number, more: false };
    }
    return { ...identity, tracing: false, trace_generation: '1', page_size: 65536, first_sequence_number: '0', last_sequence_number: '0',
      executions: url.searchParams.has('after') ? [] : [execution(0)], more: false, truncated: true };
  };
  const { page, errors } = await pageWith({ live: { api: '/api' } }, undefined, api);
  await page.waitForFunction(() => window.memoryTraceViewer.model?.runtimeCosts.length === 1);
  assert.match(await page.locator('#live-info').innerText(), /host aggregation continues/);
  assert.equal(await page.locator('#tracing-btn').innerText(), 'Stop tracing');
  costs.push({ ...costs[0], sequence_number: '1' });
  await page.waitForFunction(() => window.memoryTraceViewer.model?.runtimeCosts.length === 2);
  assert.equal(await page.evaluate(() => window.memoryTraceViewer.live.tracing), false);
  assert.equal(await page.evaluate(() => window.memoryTraceViewer.model.runtimeCostsRecording), true);
  const downloading = page.waitForEvent('download'); await page.locator('#export-btn').click();
  const chunks = [];
  for await (const chunk of await (await downloading).createReadStream()) chunks.push(chunk);
  assert.equal(JSON.parse(Buffer.concat(chunks).toString()).runtime_costs_recording, true);
  await page.locator('#tracing-btn').click();
  await page.waitForFunction(() => window.memoryTraceViewer.live.runtimeRecording === false);
  assert.deepEqual(controls, ['stop']);
  assert.equal(await page.evaluate(() => window.memoryTraceViewer.model.runtimeCostsRecording), false);
  assert.equal(await page.locator('#tracing-btn').innerText(), 'Start tracing');
  assert.doesNotMatch(await page.locator('#live-info').innerText(), /host aggregation continues/);
  assert.deepEqual(errors, []);
  await page.close();
});

test('live append preserves page positions, and generations reset even when sequence IDs repeat', async () => {
  let executions = [execution(0)], generation = '1', server = 'server-a';
  const api = async (url) => {
    if (url.pathname === '/api/traces') return { server_generation: server, server_binary_hash: 'binary-a', instances: [{ instance_id: 0, deleted: false,
      canisters: [{ canister_id: 'aaaaa-aa', tracing: true, executions: String(executions.length),
        first_sequence_number: '0', last_sequence_number: executions.at(-1).sequence_number }] }] };
    const after = url.searchParams.get('after');
    return { tracing: true, trace_generation: generation, page_size: 65536,
      charge_rules: { ['rule-' + executions.at(-1).sequence_number]: { title: 'Test observed rule' } },
      first_sequence_number: '0', last_sequence_number: executions.at(-1).sequence_number,
      executions: executions.filter((e) => after == null || BigInt(e.sequence_number) > BigInt(after)), more: false };
  };
  const { page, errors } = await pageWith({ live: { api: '/api' } }, undefined, api);
  await page.waitForFunction(() => window.memoryTraceViewer.model?.execs.length === 1);
  const before = await page.locator('#heap-wrap').boundingBox();
  const scale = await page.evaluate(() => document.getElementById('heap').style.width);
  executions.push(execution(1, { accessed_pages: [['40', '200'], ['10000', '10001']], dirty_pages: [] }));
  await page.waitForFunction(() => window.memoryTraceViewer.model?.execs.length === 2);
  assert.deepEqual(await page.evaluate(() => Object.keys(window.memoryTraceViewer.model.chargeRules).sort()), ['rule-0', 'rule-1']);
  assert.deepEqual(await page.locator('#heap-wrap').boundingBox(), before);
  assert.equal(await page.evaluate(() => document.getElementById('heap').style.width), scale);
  const order = await page.evaluate(() => Array.from(window.memoryTraceViewer.model.layout.order).slice(0, 20));
  assert.deepEqual(order, [...Array(12).keys(), ...Array.from({ length: 8 }, (_, i) => 6000 + i)]);
  generation = '2'; executions = [execution(0, { function: 'after clear' })];
  await page.waitForFunction(() => window.memoryTraceViewer.model?.execs[0]?.fn === 'after clear');
  server = 'server-b'; executions = [execution(0, { function: 'after restart' })];
  await page.waitForFunction(() => window.memoryTraceViewer.model?.execs[0]?.fn === 'after restart', null, { timeout: 10000 });
  assert.deepEqual(errors, []);
  await page.close();
});
