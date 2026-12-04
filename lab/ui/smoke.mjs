// Clicks through the extension's pages in a real browser and saves a
// screenshot of each. Fails on page errors, failed API calls (4xx/5xx from
// the extension's endpoints) or missing content. Run via ../ui-smoke.sh.
import { chromium } from 'playwright';

const PANEL = process.env.PANEL ?? 'http://127.0.0.1:18000';
const OUT = process.env.OUT ?? '/out';
const SERVER = process.env.SERVER; // uuid of a server with hostnames
const SHORT = process.env.SHORT; // its short id
const problems = [];

const browser = await chromium.launch();
const ctx = await browser.newContext({ viewport: { width: 1440, height: 1000 } });
const page = await ctx.newPage();
page.on('pageerror', (e) => problems.push(`page error: ${e.message}`));
// websocket token errors: the lab has no Wings behind the nodes
page.on('console', (m) => m.type() === 'error' && !/websocket|status of 500/i.test(m.text()) && problems.push(`console: ${m.text()}`));
page.on('response', (r) => {
  if (r.url().includes('gate-routing') && r.status() >= 400) problems.push(`HTTP ${r.status()} ${r.url()}`);
});

const login = await ctx.request.post(`${PANEL}/api/auth/login`, {
  data: { user: 'labadmin', password: 'lab-admin-password' },
});
if (!login.ok()) throw new Error(`login failed: ${login.status()}`);

async function shot(name, expect) {
  await page.waitForLoadState('networkidle');
  await page.waitForTimeout(500);
  for (const text of expect) {
    if ((await page.getByText(text, { exact: false }).count()) === 0) problems.push(`${name}: missing "${text}"`);
  }
  await page.screenshot({ path: `${OUT}/${name}.png`, fullPage: true });
  console.log(`  shot ${name}`);
}

await page.goto(`${PANEL}/admin/extensions/dev.felix920506.gaterouting`);
await shot('01-overview', ['Gateways', 'gw-in-1', 'Sync now', 'Last pass']);
await page.getByRole('button', { name: 'Preview next pass' }).click();
await shot('02-overview-preview', ['Next pass (preview, nothing applied)']);

const tabs = [
  ['Hostnames', '03-hostnames', ['Waiting for an admin', 'Assign a hostname', 'survival.play.example.com']],
  ['Server types', '03b-server-types', ['Vanilla Bedrock', 'Bedrock edition', 'egg feature "eula"', 'Automatic']],
  ['Gateways', '04-gateways', ['gw-fra-a']],
  ['Topology', '05-topology', ['edge-eu.play.example.com']],
  ['Import', '06-import', []],
  ['Settings', '07-settings', ['Installation id', 'Removal limit']],
];
for (const [tab, name, expect] of tabs) {
  await page.getByRole('tab', { name: tab }).click();
  await shot(name, expect);
}
// the gateway form with LAN TLS (D17): gw-in-1 is left on it by ext-e2e
await page.getByRole('tab', { name: 'Gateways' }).click();
await page.getByRole('row', { name: /gw-in-1/ }).getByRole('button', { name: 'Edit' }).click();
await shot('04b-gateway-lan-tls', ['Gateway certificate (LAN TLS)', 'BEGIN CERTIFICATE', 'Fetch from gateway']);
await page.getByRole('tab', { name: 'Import' }).click();
const scan = page.getByRole('button', { name: /scan/i }).first();
if (await scan.count()) {
  await scan.click();
  await shot('08-import-scan', ['survival.play.example.com']);
}

if (SERVER) {
  await page.goto(`${PANEL}/admin/servers/${SERVER}/hostnames`);
  await shot('09-admin-server-hostnames', ['survival.play.example.com', 'Assign a hostname', 'Hostname limit']);
  // assign through the form, as an admin would right after creating a server
  await page.getByPlaceholder('play.example.com').fill('UI-Test.play.example.com');
  await page.getByRole('button', { name: 'Assign', exact: true }).click();
  await shot('09b-admin-server-assigned', ['Assigned UI-Test.play.example.com', 'ui-test.play.example.com', '2 of 2 hostname(s) used']);
}
if (SHORT) {
  await page.goto(`${PANEL}/server/${SHORT}/hostnames`);
  await shot('10-user-server-hostnames', ['survival.play.example.com']);
}
// a Rust server (D16): excluded on its admin tab, and the user page says why
await page.goto(`${PANEL}/admin/servers/aa060000-0000-4000-8000-000000000045/hostnames`);
await shot('11-admin-excluded-server', ['Hostname routing', 'excluded', 'no sign of a Minecraft Java server']);
await page.goto(`${PANEL}/server/0a060000/hostnames`);
await shot('12-user-excluded-server', ['not reached through a hostname']);

await browser.close();
if (problems.length) {
  console.log('problems:\n  ' + problems.join('\n  '));
  process.exit(1);
}
console.log('ui smoke: ok');
