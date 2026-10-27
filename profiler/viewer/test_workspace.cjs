// The compact workspace must preserve exact accounting and attribution while
// making memory, compute blocks and execution metadata reachable without page scroll.
// Run with the same PLAYWRIGHT_MODULE / CHROMIUM_PATH settings as test_viewer.cjs.
const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const zlib = require('node:zlib');
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const template = fs.readFileSync(path.join(__dirname, 'viewer.html'), 'utf8');
const hash = 'a'.repeat(64);
let browser;
before(async () => { browser = await chromium.launch({ headless: true,
  ...(process.env.CHROMIUM_PATH ? { executablePath: process.env.CHROMIUM_PATH } : {}), args: ['--no-sandbox'] }); });
after(async () => { if (browser) await browser.close(); });

function trace(weights = [300000n, 100000n]) {
  const blocks = weights.map((weight, index) => ({ block_id: index + 1, function_index: index + 7,
    body_offset: String(index + 4), end_body_offset: String(index + 5), operator_ordinal: index,
    weight: String(weight), entry_weight: '1', hits: '1', instructions: String(weight) }));
  const prepaid = weights.reduce((a, b) => a + b, 0n);
  const profile = { version: 1, blocks, dynamic_charges: [], api_calls: [], rules: [], page_charges: [], stacks: [], stack_charges: [],
    stack_details_truncated: false, module_origin_map_truncated: false, module_origin_map_unavailable: false,
    ledger: { static_instructions: String(prepaid), dynamic_instructions: '0', api_instructions: '0', stable_api_instructions: '0',
      heap_page_instructions: '160000', stable_page_instructions: '0', raw_instructions: String(prepaid + 160000n),
      reported_instructions: String(prepaid + 160000n), adjustment: '0', unexplained_instructions: '0', reconciled: true },
    truncated: false, limitations: [] };
  const execution = (index) => ({ sequence_number: String(index), api_type: 'update', function: index ? 'long function name '.repeat(40) : 'canister_update transfer',
    call_context_id: String(index), time_nanos: String(1792536000000000000n + BigInt(index)), instructions: String(prepaid + 160000n),
    page_access_instructions: '160000', wasm_memory_size: '56', outcome: index ? 'error' : 'reply', message: index ? 'error details '.repeat(200) : null,
    accessed_pages: [['47', '49'], ['52', '56']], dirty_pages: [['47', '48'], ['54', '56']], dirty_pages_tracked: true,
    stable_memory_size: '385', stable_pages_tracked: true, stable_accessed_pages: [['129', '130'], ['257', '258']], stable_dirty_pages: [['257', '258']],
    module_hash: hash, module_hash_kind: 'installed_uncompressed_sha256', instruction_profile: profile });
  return { format_version: 2, wasm_page_size: '65536', modules: { [hash]: { version: 2, instrumentation_version: 1,
    module_sha256: Array(32).fill(0xaa), origin_map_truncated: false,
    operators: blocks.map((block, index) => ({ origin_id: index, function_index: block.function_index, body_offset: block.body_offset, operator_ordinal: index, weight: '1' })),
    blocks: blocks.map((block, index) => ({ ...block, origin_ids: [index] })), instrumented_ranges: [] } }, executions: [execution(0), execution(1)] };
}

async function openTrace(data, viewport = { width: 1440, height: 900 }, api) {
  const page = await browser.newPage({ viewport });
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.route('http://workspace.test/**', async route => {
    const url = new URL(route.request().url());
    if (url.pathname.startsWith('/api/')) {
      const result = await api(url, route.request());
      return route.fulfill(result.png ? { contentType: 'image/png', body: result.png }
        : { contentType: 'application/json', body: JSON.stringify(result) });
    }
    return route.fulfill({ contentType: 'text/html',
      body: template.replace('<script type="application/json" id="trace-data">null</script>',
        `<script type="application/json" id="trace-data">${JSON.stringify(data).replace(/</g, '\\u003c')}</script>`) });
  });
  await page.goto('http://workspace.test/');
  await page.waitForFunction(() => window.memoryTraceViewer?.model?.execs.length === 2);
  return { page, errors };
}
async function workspace(page, name) { await page.locator(`#workspace-tabs [data-workspace="${name}"]`).click(); await page.evaluate(() => new Promise(requestAnimationFrame)); }
async function fitsViewport(page) {
  const dimensions = await page.evaluate(() => ({ width: innerWidth, height: innerHeight,
    scrollWidth: document.documentElement.scrollWidth, scrollHeight: document.documentElement.scrollHeight,
    bodyWidth: document.body.scrollWidth, bodyHeight: document.body.scrollHeight }));
  assert.ok(dimensions.scrollWidth <= dimensions.width && dimensions.bodyWidth <= dimensions.width, JSON.stringify(dimensions));
  assert.ok(dimensions.scrollHeight <= dimensions.height + 1 && dimensions.bodyHeight <= dimensions.height + 1, JSON.stringify(dimensions));
  for (const selector of ['#workspace-tabs', '.selectionbar', '#timeline-card']) {
    const box = await page.locator(selector).boundingBox();
    assert.ok(box && box.y >= 0 && box.y + box.height <= dimensions.height + 1, `${selector}: ${JSON.stringify(box)}`);
  }
}

test('desktop workspaces fit one screen and preserve selection and memory geometry', async () => {
  for (const viewport of [{ width: 1440, height: 900 }, { width: 1366, height: 768 }]) {
    const { page, errors } = await openTrace(trace(), viewport);
    await fitsViewport(page);
    const memory = await page.locator('#heap-wrap').boundingBox();
    const timeline = await page.locator('#timeline-card').boundingBox();
    assert.ok(memory.height >= 280, JSON.stringify(memory));
    for (const position of [1, 0]) {
      await page.evaluate(position => window.memoryTraceViewer.selectPos(position), position);
      assert.deepEqual(await page.locator('#heap-wrap').boundingBox(), memory);
      assert.deepEqual(await page.locator('#timeline-card').boundingBox(), timeline);
      await fitsViewport(page);
    }
    await page.locator('#inspector-tab-details').click();
    assert.equal(await page.locator('#details').isVisible(), true);
    await fitsViewport(page);
    for (const name of ['compute', 'executions', 'memory']) {
      await workspace(page, name);
      await fitsViewport(page);
      assert.equal(await page.evaluate(() => window.memoryTraceViewer.state.cursor), 0);
      assert.deepEqual(await page.locator('#timeline-card').boundingBox(), timeline);
    }
    assert.deepEqual(await page.locator('#heap-wrap').boundingBox(), memory);
    assert.deepEqual(errors, []);
    await page.close();
  }
});

test('workspace tabs support keyboard navigation and retain execution context', async () => {
  const { page, errors } = await openTrace(trace());
  await page.locator('#workspace-tab-memory').focus();
  await page.keyboard.press('ArrowRight');
  assert.equal(await page.locator('#workspace-tab-compute').getAttribute('aria-selected'), 'true');
  assert.equal(await page.locator('#compute-workspace').isVisible(), true);
  await page.keyboard.press('End');
  assert.equal(await page.locator('#workspace-tab-executions').getAttribute('aria-selected'), 'true');
  await page.keyboard.press('Home');
  assert.equal(await page.locator('#workspace-tab-system').getAttribute('aria-selected'), 'true');
  await workspace(page, 'memory');
  await page.locator('#selection-next').click();
  assert.equal(await page.evaluate(() => window.memoryTraceViewer.state.cursor), 1);
  await workspace(page, 'compute');
  assert.equal(await page.evaluate(() => window.memoryTraceViewer.state.cursor), 1);
  await page.locator('#inspector-tab-details').click();
  assert.match(await page.locator('#details').innerText(), /long function name/);
  assert.deepEqual(errors, []);
  await page.close();
});

test('metered block areas represent prepaid weights and click through to exact operators', async () => {
  const { page, errors } = await openTrace(trace());
  await workspace(page, 'compute');
  await page.locator('#profile-seg [data-profile="blocks"]').click();
  const map = page.locator('#compute-map');
  assert.equal(await map.getAttribute('data-prepaid-instructions'), '400000');
  assert.equal(await map.getAttribute('data-retained-blocks'), '2');
  const large = page.locator('#compute-map [data-block-key="7:1"]');
  const small = page.locator('#compute-map [data-block-key="8:2"]');
  const a = await large.boundingBox(), b = await small.boundingBox();
  assert.ok(a && b && a.width > 0 && b.width > 0 && a.height > 0 && b.height > 0);
  assert.ok(Math.abs(a.width * a.height / (b.width * b.height) - 3) < 0.05);
  await small.click();
  assert.equal(await small.getAttribute('aria-pressed'), 'true');
  assert.match(await page.locator('#compute-block-detail').innerText(), /func\[8\] \/ block 2/);
  assert.match(await page.locator('#profile-table tr.current').innerText(), /func\[8\]/);
  await small.dblclick();
  assert.match(await page.locator('#profile-detail').innerText(), /Original installed-module function 8/);
  assert.match(await page.locator('#profile-detail').innerText(), /origin 1/);
  await fitsViewport(page);
  assert.deepEqual(errors, []);
  await page.close();
});

test('metered block totals stay exact beyond Number precision and bounded visual grouping retains all blocks', async () => {
  const weights = [9007199254740993n, ...Array(299).fill(1n)];
  const { page, errors } = await openTrace(trace(weights));
  await workspace(page, 'compute');
  await page.locator('#profile-seg [data-profile="blocks"]').click();
  assert.equal(await page.locator('#compute-map').getAttribute('data-prepaid-instructions'), '9007199254741292');
  assert.equal(await page.locator('#compute-map').getAttribute('data-retained-blocks'), '300');
  assert.equal(await page.locator('#compute-map .compute-block-cell').count(), 256);
  assert.match(await page.locator('#compute-map [data-block-key="7:1"]').getAttribute('aria-label'), /9,007,199,254,740,993/);
  assert.match(await page.locator('#compute-map .other').getAttribute('aria-label'), /Other 45 retained blocks/);
  const invalid = await page.locator('#compute-map .compute-block-cell').evaluateAll(nodes => nodes.some(node =>
    ['left', 'top', 'width', 'height'].some(name => !Number.isFinite(parseFloat(node.style[name])) || parseFloat(node.style[name]) < 0)));
  assert.equal(invalid, false);
  const downloadEvent = page.waitForEvent('download');
  await page.locator('#export-btn').click();
  const chunks = []; for await (const chunk of await (await downloadEvent).createReadStream()) chunks.push(chunk);
  const exported = JSON.parse(Buffer.concat(chunks).toString());
  assert.equal(exported.executions[0].instruction_profile.blocks.length, 300);
  assert.equal(exported.executions[0].instruction_profile.blocks[0].instructions, '9007199254740993');
  assert.deepEqual(errors, []);
  await page.close();
});

test('stable page projection preserves heap coordinates in exported traces and labels unavailable legacy evidence', async () => {
  const data = trace();
  const { page, errors } = await openTrace(data);
  await page.locator('#memory-kind-select').selectOption('stable');
  assert.equal(await page.evaluate(() => window.memoryTraceViewer.state.memory), 'stable');
  assert.equal(await page.evaluate(() => window.memoryTraceViewer.model.layout.slotOf.has(129)), true);
  assert.match(await page.locator('#heap-title').innerText(), /Stable/);
  await workspace(page, 'executions');
  await page.locator('#table-seg [data-table="executions"]').click();
  assert.match(await page.locator('#table thead').innerText(), /Stable accessed/);
  assert.match(await page.locator('#table thead').innerText(), /Stable written/);
  assert.match(await page.locator('#table thead').innerText(), /Stable size/);
  assert.match(await page.locator('#table thead').innerText(), /Heap page fees/);
  const downloadEvent = page.waitForEvent('download');
  await page.locator('#export-btn').click();
  const chunks = []; for await (const chunk of await (await downloadEvent).createReadStream()) chunks.push(chunk);
  const exported = JSON.parse(Buffer.concat(chunks).toString());
  assert.deepEqual(exported.executions[0].accessed_pages, data.executions[0].accessed_pages);
  assert.deepEqual(exported.executions[0].dirty_pages, data.executions[0].dirty_pages);
  assert.equal(exported.executions[0].wasm_memory_size, '56');
  assert.deepEqual(exported.executions[0].stable_accessed_pages, [['129', '130'], ['257', '258']]);
  await workspace(page, 'memory');
  await page.locator('#memory-kind-select').selectOption('heap');
  assert.equal(await page.evaluate(() => window.memoryTraceViewer.model.layout.slotOf.has(47)), true);
  await workspace(page, 'executions');
  assert.match(await page.locator('#table thead').innerText(), /Heap accessed/);
  assert.deepEqual(errors, []); await page.close();

  const legacy = trace();
  for (const execution of legacy.executions) {
    delete execution.stable_memory_size; delete execution.stable_pages_tracked;
    delete execution.stable_accessed_pages; delete execution.stable_dirty_pages;
  }
  const other = await openTrace(legacy);
  await other.page.locator('#memory-kind-select').selectOption('stable');
  assert.match(await other.page.locator('#heap-scale-note').innerText(), /unavailable|not recorded/i);
  assert.deepEqual(other.errors, []); await other.page.close();
});

function pngChunk(type, data) {
  const name = Buffer.from(type), payload = Buffer.concat([name, data]);
  let crc = 0xffffffff;
  for (const byte of payload) {
    crc ^= byte;
    for (let bit = 0; bit < 8; bit++) crc = (crc >>> 1) ^ ((crc & 1) ? 0xedb88320 : 0);
  }
  const length = Buffer.alloc(4), checksum = Buffer.alloc(4);
  length.writeUInt32BE(data.length); checksum.writeUInt32BE((crc ^ 0xffffffff) >>> 0);
  return Buffer.concat([length, payload, checksum]);
}
function atlasPng(colors) {
  const width = 515, height = 268, stride = width * 4 + 1, bytes = Buffer.alloc(stride * height);
  for (let y = 0; y < height; y++) for (let x = 0; x < width; x++) {
    const page = x >= 258 && x < 514 ? 1 : x >= 1 && x < 257 ? 0 : -1;
    const rgb = y >= 11 && y < 267 && page >= 0 ? colors[page] : [225, 0, 255];
    const offset = y * stride + 1 + x * 4;
    bytes[offset] = rgb[0]; bytes[offset + 1] = rgb[1]; bytes[offset + 2] = rgb[2]; bytes[offset + 3] = 255;
  }
  const header = Buffer.alloc(13); header.writeUInt32BE(width); header.writeUInt32BE(height, 4); header[8] = 8; header[9] = 6;
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), pngChunk('IHDR', header), pngChunk('IDAT', zlib.deflateSync(bytes)), pngChunk('IEND', Buffer.alloc(0))]);
}
function snapshotSummary(view) {
  const palettes = {
    data: [{ class: 'unchanged_zero', label: 'UNCHANGED ZERO', rgb: [28, 33, 43] },
      { class: 'became_nonzero', label: 'ZERO TO NONZERO', rgb: [245, 158, 11] },
      { class: 'became_zero', label: 'NONZERO TO ZERO', rgb: [147, 51, 234] }],
    reads: { unobserved_rgb: [0, 0, 0], brightness: [{ brightness: 64, minimum_reads: '1', maximum_reads: '1',
      heap_rgb: [0, 64, 64], stable_direct_rgb: [0, 64, 0], stable_native_rgb: [64, 25, 0] }] },
    writes: { unobserved_rgb: [0, 0, 0], brightness: [{ brightness: 64, minimum_writes: '1', maximum_writes: '1',
      heap_rgb: [64, 0, 24], stable_rgb: [64, 24, 0] }] },
  };
  return { format_version: 2, view, snapshot_id: '22222222-2222-4222-8222-222222222222', comparison_snapshot_id: '11111111-1111-4111-8111-111111111111',
    snapshot: { snapshot_id: '22222222-2222-4222-8222-222222222222', label: 'After', instance_id: 0, canister_id: 'aaaaa-aa' },
    comparison_snapshot: { snapshot_id: '11111111-1111-4111-8111-111111111111', label: 'Before', instance_id: 0, canister_id: 'aaaaa-aa' },
    selection: { kind: 'touched', memory: 'both', known_touched_pages: '2', page_offset: '0', page_count: '2', more: false, next_page_offset: null },
    image: { width: 515, height: 268, byte_pixel_width: 256, byte_pixel_height: 256 }, palette: palettes[view],
    pages: [['heap', '47', 'H:47'], ['stable', '257', 'S:257']].map(([memory, index, id], position) => ({
      id, memory, page_index: index, start_address: String(BigInt(index) * 65536n), end_address_exclusive: String((BigInt(index) + 1n) * 65536n),
      byte_pixel_body: { x: position ? 258 : 1, y: 11, width: 256, height: 256 },
      page_evidence: { accessed: true, dirty: true, memory, granularity_bytes: '65536' },
      ...(view === 'data' ? { counts: { after_nonzero_bytes: '17', changed_existing_bytes: '2' } } :
        view === 'reads' ? { reads: { distinct_observed_bytes: '4' } } : { writes: { distinct_observed_bytes: '3' } }),
    })), read_profile: { complete: true }, write_profile: { complete: true }, execution_evidence: { complete: true }, coverage: {} };
}

test('byte atlas keeps native crop coordinates, square geometry and independent data/read/write palettes', async () => {
  const colors = { data: [[245, 158, 11], [147, 51, 234]], reads: [[0, 64, 64], [64, 25, 0]], writes: [[64, 0, 24], [64, 24, 0]] };
  const requests = [];
  const { page, errors } = await openTrace(trace(), { width: 1366, height: 768 }, async url => {
    const view = url.searchParams.get('view') || 'data';
    requests.push({ view, memory: url.searchParams.get('memory'), compare: url.searchParams.get('compare_to') });
    return url.pathname.endsWith('/image.png') ? { png: atlasPng(colors[view]) } : snapshotSummary(view);
  });
  await page.evaluate(async () => {
    window.memoryTraceViewer.setMemoryView('snapshots');
    await window.memoryTraceViewer.setSnapshotPair('11111111-1111-4111-8111-111111111111', '22222222-2222-4222-8222-222222222222');
  });
  await page.waitForFunction(() => window.memoryTraceViewer.snapshots.current?.summary.view === 'data');
  const boxes = await page.locator('#snapshot-grid canvas').evaluateAll(nodes => nodes.map(node => {
    const box = node.getBoundingClientRect(); return { x: box.x, y: box.y, width: box.width, height: box.height };
  }));
  assert.equal(boxes.length, 2);
  for (const box of boxes) assert.ok(Math.abs(box.width - box.height) < 0.1, JSON.stringify(box));
  for (const view of ['data', 'reads', 'writes']) {
    await page.locator(`#snapshot-view-seg [data-snapshot-view="${view}"]`).click();
    await page.waitForFunction(view => window.memoryTraceViewer.snapshots.current?.summary.view === view, view);
    const pixels = await page.locator('#snapshot-grid canvas').evaluateAll(nodes => nodes.map(node => Array.from(node.getContext('2d').getImageData(0, 0, 1, 1).data).slice(0, 3)));
    assert.deepEqual(pixels, colors[view], `${view} must preserve actual native PNG body pixels`);
    const current = await page.locator('#snapshot-grid canvas').evaluateAll(nodes => nodes.map(node => {
      const box = node.getBoundingClientRect(); return { x: box.x, y: box.y, width: box.width, height: box.height };
    }));
    assert.deepEqual(current, boxes, 'changing the byte view must not move page bodies');
    assert.deepEqual(await page.locator('#snapshot-grid .snapshot-tile').evaluateAll(nodes => nodes.map(node => node.dataset.pageId)), ['H:47', 'S:257']);
    await fitsViewport(page);
  }
  assert.match(await page.locator('#memory-page-detail').innerText(), /Distinct written bytes\s+3/);
  assert.doesNotMatch(await page.locator('#memory-page-detail').innerText(), /Changed bytes\s+3/);
  assert.ok(requests.every(request => request.memory === 'both' && request.compare === '11111111-1111-4111-8111-111111111111'));
  await page.locator('#snapshot-grid [data-page-id="S:257"]').click();
  assert.match(await page.locator('#memory-page-detail').innerText(), /Page S:257/);
  assert.deepEqual(errors, []); await page.close();
});

test('a late read-mask image cannot replace a newer write-mask selection', async () => {
  const colors = { data: [[245, 158, 11], [147, 51, 234]], reads: [[0, 64, 64], [64, 25, 0]], writes: [[64, 0, 24], [64, 24, 0]] };
  let readImageRequested;
  const readImageSeen = new Promise(resolve => { readImageRequested = resolve; });
  const { page, errors } = await openTrace(trace(), undefined, async url => {
    const view = url.searchParams.get('view') || 'data';
    if (url.pathname.endsWith('/image.png')) {
      if (view === 'reads') { readImageRequested(); await new Promise(resolve => setTimeout(resolve, 200)); }
      return { png: atlasPng(colors[view]) };
    }
    return snapshotSummary(view);
  });
  await page.evaluate(async () => {
    window.memoryTraceViewer.setMemoryView('snapshots');
    await window.memoryTraceViewer.setSnapshotPair('11111111-1111-4111-8111-111111111111', '22222222-2222-4222-8222-222222222222');
  });
  await page.locator('#snapshot-view-seg [data-snapshot-view="reads"]').click();
  await readImageSeen;
  await page.locator('#snapshot-view-seg [data-snapshot-view="writes"]').click();
  await page.waitForFunction(() => window.memoryTraceViewer.snapshots.current?.summary.view === 'writes');
  await page.waitForTimeout(260);
  assert.equal(await page.evaluate(() => window.memoryTraceViewer.snapshots.current.summary.view), 'writes');
  assert.deepEqual(await page.locator('#snapshot-grid canvas').evaluateAll(nodes => nodes.map(node => Array.from(node.getContext('2d').getImageData(0, 0, 1, 1).data).slice(0, 3))), colors.writes);
  assert.equal(await page.locator('#snapshot-view-seg [data-snapshot-view="writes"]').getAttribute('aria-pressed'), 'true');
  assert.deepEqual(errors, []); await page.close();
});
