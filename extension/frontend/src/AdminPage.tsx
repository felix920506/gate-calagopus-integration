import {
  Alert,
  Badge,
  Button,
  Checkbox,
  Code,
  Group,
  MultiSelect,
  NumberInput,
  PasswordInput,
  Select,
  Stack,
  Switch,
  Table,
  Tabs,
  Text,
  Textarea,
  TextInput,
} from '@mantine/core';
import { useEffect, useState } from 'react';
import { api, type Json } from './api.ts';
import LanClient from './LanClient.tsx';
import ServerTypes from './ServerTypes.tsx';
import { LoadError, Section, stateColor, useAction, useLoad, when } from './ui.tsx';

// ---- overview --------------------------------------------------------------

function Overview({ goTo }: { goTo: (tab: string) => void }) {
  const status = useLoad<Json>(() => api.get('/status'));
  const action = useAction();
  const [plan, setPlan] = useState<Json | null>(null);
  const s = status.data;
  const report = s?.last_pass?.report;

  return (
    <Stack>
      <LoadError error={status.error} />
      {action.feedback}
      {s?.setup_state === 'unconfigured' && (
        <Alert color='blue' title='Set up hostname routing'>
          <Stack gap='xs'>
            <Text size='sm'>
              Register your gateways, edge targets and zones first (Gateways and Topology tabs). Then either import the
              routes your gateways already have, or start from scratch. Starting from scratch puts every existing server in
              the pending queue until an admin assigns its hostname; nothing is generated automatically.
            </Text>
            <Group>
              <Button size='xs' variant='light' onClick={() => goTo('import')}>
                Import existing setup
              </Button>
              <Button
                size='xs'
                loading={action.busy}
                onClick={() =>
                  action.run(async () => {
                    const r = await api.post('/setup/scratch');
                    status.reload();
                    return r;
                  }, 'Existing servers were added to the pending queue.')
                }
              >
                Start from scratch
              </Button>
            </Group>
          </Stack>
        </Alert>
      )}
      {s && (
        <Group>
          <Badge size='lg' variant='light'>
            {s.hostnames} hostnames
          </Badge>
          <Badge size='lg' variant='light' color={s.pending ? 'yellow' : 'gray'}>
            {s.pending} pending
          </Badge>
          <Badge size='lg' variant='light' color={s.dns_problems ? 'red' : 'gray'}>
            {s.dns_problems} DNS problems
          </Badge>
          <Badge size='lg' variant='light' color={s.cloudflare_configured ? 'green' : 'red'}>
            Cloudflare {s.cloudflare_configured ? 'configured' : 'not configured'}
          </Badge>
        </Group>
      )}
      <Section
        title='Gateways'
        right={
          <Group>
            <Button
              size='xs'
              variant='light'
              loading={action.busy}
              onClick={() => action.run(async () => setPlan(await api.get('/plan')))}
            >
              Preview next pass
            </Button>
            <Button
              size='xs'
              loading={action.busy}
              onClick={() =>
                action.run(async () => {
                  await api.post('/sync');
                  status.reload();
                }, 'Sync finished.')
              }
            >
              Sync now
            </Button>
          </Group>
        }
      >
        <Table striped>
          <Table.Thead>
            <Table.Tr>
              <Table.Th>Name</Table.Th>
              <Table.Th>Mode</Table.Th>
              <Table.Th>Inbound</Table.Th>
              <Table.Th>Gate</Table.Th>
              <Table.Th>Hostnames</Table.Th>
              <Table.Th>Last pass</Table.Th>
              <Table.Th>Last action</Table.Th>
            </Table.Tr>
          </Table.Thead>
          <Table.Tbody>
            {(s?.gateways ?? []).map((g: Json) => (
              <Table.Tr key={g.uuid}>
                <Table.Td>{g.name}</Table.Td>
                <Table.Td>
                  <Badge miw='max-content' color={g.mode === 'managed' ? 'green' : 'gray'}>{g.mode}</Badge>
                </Table.Td>
                <Table.Td>{g.detected?.inbound_mode ?? 'not probed'}</Table.Td>
                <Table.Td>{g.detected?.gate_version ?? '-'}</Table.Td>
                <Table.Td>{g.known_hosts.length}</Table.Td>
                <Table.Td>{when(g.last_sync_at)}</Table.Td>
                <Table.Td>
                  {g.last_error ? (
                    <Text c='red' size='sm'>
                      {g.last_error}
                    </Text>
                  ) : (
                    <Text size='sm'>{report?.gateways?.[g.name]?.action ?? '-'}</Text>
                  )}
                </Table.Td>
              </Table.Tr>
            ))}
          </Table.Tbody>
        </Table>
        {s?.last_pass && (
          <Text size='sm' c='dimmed'>
            Last pass {when(s.last_pass.finished_at)} ({s.last_pass.duration_ms} ms)
            {report ? `, ${report.live_hostnames.length} hostname(s) live` : ''}
          </Text>
        )}
        {s?.last_pass?.error && <Alert color='red'>{s.last_pass.error}</Alert>}
        {(report?.held ?? []).length > 0 && (
          <Alert color='orange' title='Removals held back'>
            <Stack gap='xs'>
              <Text size='sm'>
                The last pass would have removed more than {s?.removal_limit ?? 'the configured number of'} routes or DNS
                records at once, so it kept them. Check <i>Preview next pass</i>; if the removals are intended, confirm them.
              </Text>
              {report.held.map((h: string) => (
                <div key={h}>{h}</div>
              ))}
              <Group>
                <Button
                  size='xs'
                  color='orange'
                  loading={action.busy}
                  onClick={() =>
                    action.run(async () => {
                      await api.post('/sync', { allow_removals: true });
                      status.reload();
                    }, 'Sync finished; the held removals were carried out.')
                  }
                >
                  Sync and allow removals
                </Button>
              </Group>
            </Stack>
          </Alert>
        )}
        {(report?.blocked ?? []).length > 0 && (
          <Alert color='red' title='Nothing is applied until these are fixed'>
            {report.blocked.map((b: string) => (
              <div key={b}>{b}</div>
            ))}
          </Alert>
        )}
        {(report?.issues ?? []).length > 0 && (
          <Alert color='yellow' title='Issues'>
            {report.issues.map((i: Json, n: number) => (
              <div key={n}>
                [{i.severity}] {i.subject}: {i.message}
              </div>
            ))}
          </Alert>
        )}
      </Section>
      {plan && <PlanView plan={plan} />}
    </Stack>
  );
}

function PlanView({ plan }: { plan: Json }) {
  return (
    <Section title='Next pass (preview, nothing applied)'>
      {(plan.blocked ?? []).length > 0 && <Alert color='red'>{plan.blocked.join('\n')}</Alert>}
      <Table>
        <Table.Tbody>
          {Object.entries(plan.gateways ?? {}).map(([name, o]: [string, Json]) => (
            <Table.Tr key={name}>
              <Table.Td>{name}</Table.Td>
              <Table.Td>{o.action}</Table.Td>
              <Table.Td>
                {o.deferred.length > 0 && <div>deferred: {o.deferred.join(', ')}</div>}
                {o.partial.length > 0 && <div>ready hops only: {o.partial.join(', ')}</div>}
                {(o.held ?? []).length > 0 && <div>removal held back: {o.held.join(', ')}</div>}
                {(o.kept_invalid ?? []).length > 0 && <div>kept while invalid: {o.kept_invalid.join(', ')}</div>}
              </Table.Td>
            </Table.Tr>
          ))}
        </Table.Tbody>
      </Table>
      {(plan.held ?? []).length > 0 && (
        <Alert color='orange' title='These removals would be held back'>
          {plan.held.join('\n')}
        </Alert>
      )}
      <Text fw={500}>DNS</Text>
      {(plan.dns?.ops ?? []).length === 0 ? (
        <Text size='sm'>in sync</Text>
      ) : (
        <Code block>{plan.dns.ops.map((o: Json) => JSON.stringify(o[1])).join('\n')}</Code>
      )}
      <Text fw={500}>Hostnames</Text>
      <Table>
        <Table.Tbody>
          {(plan.hostnames ?? []).map((h: Json) => (
            <Table.Tr key={h.id}>
              <Table.Td>{h.hostname}</Table.Td>
              <Table.Td>{h.backend ?? '-'}</Table.Td>
              <Table.Td>{[...(h.carriers ?? [])].join(', ')}</Table.Td>
              <Table.Td>
                {h.state.state}
                {h.state.reason ? `: ${h.state.reason}` : ''}
              </Table.Td>
            </Table.Tr>
          ))}
        </Table.Tbody>
      </Table>
    </Section>
  );
}

// ---- hostnames & pending -----------------------------------------------------

function Hostnames() {
  const [search, setSearch] = useState('');
  const hostnames = useLoad<Json[]>(() => api.get('/hostnames', { search }), [search]);
  const pending = useLoad<Json[]>(() => api.get('/pending'));
  const targets = useLoad<Json[]>(() => api.get('/targets'));
  const action = useAction();
  const [server, setServer] = useState<Json | null>(null);

  const reloadAll = () => {
    hostnames.reload();
    pending.reload();
  };

  return (
    <Stack>
      {action.feedback}
      <Section title='Waiting for an admin'>
        <LoadError error={pending.error} />
        {(pending.data ?? []).length === 0 ? (
          <Text size='sm'>No servers are waiting for a hostname.</Text>
        ) : (
          <Table>
            <Table.Thead>
              <Table.Tr>
                <Table.Th>Server</Table.Th>
                <Table.Th>Waiting since</Table.Th>
                <Table.Th>Generated after</Table.Th>
                <Table.Th>Would generate</Table.Th>
                <Table.Th />
              </Table.Tr>
            </Table.Thead>
            <Table.Tbody>
              {(pending.data ?? []).map((p: Json) => (
                <Table.Tr key={p.server_uuid}>
                  <Table.Td>
                    {p.server_name} <Text span c='dimmed' size='xs'>{p.uuid_short}</Text>
                    {p.note && (
                      <Text size='xs' c='dimmed'>
                        {p.note}
                      </Text>
                    )}
                  </Table.Td>
                  <Table.Td>{when(p.created)}</Table.Td>
                  <Table.Td>{p.deadline ? when(p.deadline) : 'never (waits for an admin)'}</Table.Td>
                  <Table.Td>{p.would_generate ?? 'no zone configured'}</Table.Td>
                  <Table.Td>
                    <Group gap='xs'>
                      <Button size='xs' variant='light' onClick={() => setServer({ uuid: p.server_uuid, name: p.server_name })}>
                        Assign
                      </Button>
                      <Button
                        size='xs'
                        loading={action.busy}
                        disabled={!p.would_generate}
                        onClick={() =>
                          action.run(async () => {
                            await api.post(`/pending/${p.server_uuid}/generate`);
                            reloadAll();
                          }, `Generated ${p.would_generate}.`)
                        }
                      >
                        Generate
                      </Button>
                    </Group>
                  </Table.Td>
                </Table.Tr>
              ))}
            </Table.Tbody>
          </Table>
        )}
      </Section>

      <AssignHostname
        server={server}
        setServer={setServer}
        targets={targets.data ?? []}
        onDone={reloadAll}
      />

      <Section title='Hostnames'>
        <TextInput placeholder='Search hostname or server' value={search} onChange={(e) => setSearch(e.currentTarget.value)} />
        <LoadError error={hostnames.error} />
        <Table striped>
          <Table.Thead>
            <Table.Tr>
              <Table.Th>Hostname</Table.Th>
              <Table.Th>Server</Table.Th>
              <Table.Th>Edge target</Table.Th>
              <Table.Th>Routing</Table.Th>
              <Table.Th>DNS</Table.Th>
              <Table.Th />
            </Table.Tr>
          </Table.Thead>
          <Table.Tbody>
            {(hostnames.data ?? []).map((h: Json) => (
              <Table.Tr key={h.uuid}>
                <Table.Td>
                  {h.hostname}
                  <Text size='xs' c='dimmed'>
                    {h.source}
                    {h.allocation_uuid ? ', pinned allocation' : ''}
                  </Text>
                </Table.Td>
                <Table.Td>{h.server_name}</Table.Td>
                <Table.Td>
                  <Select
                    size='xs'
                    data={(targets.data ?? []).map((t: Json) => ({ value: t.uuid, label: t.name }))}
                    value={h.target_uuid}
                    onChange={(v) =>
                      v &&
                      action.run(async () => {
                        await api.patch(`/hostnames/${h.uuid}`, { target_uuid: v });
                        hostnames.reload();
                      })
                    }
                  />
                </Table.Td>
                <Table.Td>
                  <Badge miw='max-content' color={h.live ? 'green' : 'yellow'}>{h.live ? 'live' : 'not live'}</Badge>
                  {h.server_excluded && (
                    <Badge miw='max-content' color='orange' ml='xs' title='The server is excluded from hostname routing'>
                      server excluded
                    </Badge>
                  )}
                </Table.Td>
                <Table.Td>
                  <Badge miw='max-content' color={stateColor[h.dns_state] ?? 'gray'}>{h.dns_state}</Badge>
                  {h.dns_error && (
                    <Text size='xs' c='dimmed'>
                      {h.dns_error}
                    </Text>
                  )}
                </Table.Td>
                <Table.Td>
                  <Button
                    size='xs'
                    color='red'
                    variant='subtle'
                    loading={action.busy}
                    onClick={() =>
                      window.confirm(`Remove ${h.hostname}? Its DNS record is deleted on the next pass.`) &&
                      action.run(async () => {
                        await api.del(`/hostnames/${h.uuid}`);
                        hostnames.reload();
                      })
                    }
                  >
                    Remove
                  </Button>
                </Table.Td>
              </Table.Tr>
            ))}
          </Table.Tbody>
        </Table>
      </Section>
    </Stack>
  );
}

function AssignHostname({
  server,
  setServer,
  targets,
  onDone,
}: {
  server: Json | null;
  setServer: (s: Json | null) => void;
  targets: Json[];
  onDone: () => void;
}) {
  const [query, setQuery] = useState('');
  const servers = useLoad<Json[]>(() => api.get('/servers', { search: query }), [query]);
  const [hostname, setHostname] = useState('');
  const [target, setTarget] = useState<string | null>(null);
  const [allocation, setAllocation] = useState<string | null>(null);
  const action = useAction();
  const selected = (servers.data ?? []).find((s: Json) => s.uuid === server?.uuid) ?? null;

  useEffect(() => {
    if (server && !selected) setQuery(server.name ?? '');
  }, [server, selected]);

  return (
    <Section title='Assign a hostname'>
      {action.feedback}
      <Group align='end'>
        <Select
          label='Server'
          searchable
          w={260}
          data={(servers.data ?? []).map((s: Json) => ({
            value: s.uuid,
            label: `${s.name} (${s.uuid_short})${s.routing?.routing === 'exclude' ? ', excluded' : ''}`,
          }))}
          value={server?.uuid ?? null}
          onSearchChange={setQuery}
          onChange={(v) => setServer(v ? { uuid: v } : null)}
        />
        <TextInput
          label='Hostname'
          w={280}
          placeholder='play.example.com'
          value={hostname}
          onChange={(e) => setHostname(e.currentTarget.value)}
        />
        <Select
          label='Edge target'
          clearable
          placeholder="zone's default"
          w={240}
          data={targets.map((t: Json) => ({ value: t.uuid, label: t.name }))}
          value={target}
          onChange={setTarget}
        />
        <Select
          label='Allocation'
          clearable
          placeholder='follow primary'
          w={200}
          data={(selected?.allocations ?? []).map((a: Json) => ({
            value: a.uuid,
            label: `${a.ip}:${a.port}${a.primary ? ' (primary)' : ''}`,
          }))}
          value={allocation}
          onChange={setAllocation}
        />
        <Button
          loading={action.busy}
          disabled={!server || !hostname || selected?.routing?.routing === 'exclude'}
          onClick={() =>
            action
              .run(
                () =>
                  api.post('/hostnames', {
                    server: server?.uuid,
                    hostname,
                    target_uuid: target,
                    allocation_uuid: allocation,
                  }),
                `Assigned ${hostname}. DNS follows once every ingress gateway carries it.`,
              )
              .then((ok) => {
                if (ok) {
                  setHostname('');
                  servers.reload();
                  onDone();
                }
              })
          }
        >
          Assign
        </Button>
      </Group>
      {selected?.routing?.routing === 'exclude' && (
        <Text size='sm' c='dimmed'>
          {selected.name} is excluded from hostname routing ({selected.routing.reason}). Change it on the Server types
          tab or the server's Hostnames tab.
        </Text>
      )}
      {selected && (
        <Group align='end'>
          <Text size='sm'>
            {selected.hostnames} of {selected.hostname_limit} hostname(s) used.
          </Text>
          <NumberInput
            size='xs'
            w={120}
            min={0}
            max={64}
            label='Hostname limit'
            defaultValue={selected.hostname_limit}
            key={selected.uuid}
            onBlur={(e) => {
              const limit = Number(e.currentTarget.value);
              if (limit !== selected.hostname_limit) {
                action.run(async () => {
                  await api.put(`/servers/${selected.uuid}/limit`, { limit });
                  servers.reload();
                }, 'Limit updated.');
              }
            }}
          />
        </Group>
      )}
    </Section>
  );
}

// ---- gateways ----------------------------------------------------------------

const emptyGateway = {
  name: '',
  api_url: '',
  api_token: '',
  api_fallback_url: '',
  access_client_id: '',
  access_client_secret: '',
  lan_certs: '',
  fallback_enabled: true,
  upstream_address: '',
  egress_ips: '',
  reach_mode: 'none',
  reach_nodes: [] as string[],
  reach_locations: [] as string[],
};

// LAN TLS (D17): the gateway's self-signed certificate, the only one the
// panel accepts on the primary URL. Fetched and confirmed by fingerprint, or
// pasted from lan/gateway.crt.
function LanCertificate({ form, setForm }: { form: Json; setForm: (f: Json) => void }) {
  const action = useAction();
  const fetchCert = () =>
    action.run(async () => {
      const r = await api.post('/lan/fetch', { url: form.api_url });
      const ok = window.confirm(
        `The gateway presented a certificate with SHA-256 fingerprint\n\n${r.fingerprint}\n\n` +
          'Trust it only if this is the fingerprint lan-tls.sh printed on the gateway.',
      );
      if (ok) setForm({ ...form, lan_certs: r.pem });
    });
  if (!form.api_url.startsWith('https://') && !form.lan_certs) return null;
  return (
    <Stack gap={4}>
      {action.feedback}
      <Textarea
        label='Gateway certificate (LAN TLS)'
        description="Self-signed certificate(s) from the gateway's lan/gateway.crt. When set, the primary URL accepts only these and the panel presents its client certificate (Settings). Leave empty for a URL with a public certificate."
        placeholder='-----BEGIN CERTIFICATE-----'
        autosize
        minRows={2}
        maxRows={8}
        styles={{ input: { fontFamily: 'monospace', fontSize: 11 } }}
        value={form.lan_certs}
        onChange={(e) => setForm({ ...form, lan_certs: e.currentTarget.value })}
      />
      <Group>
        <Button size='xs' variant='light' loading={action.busy} disabled={!form.api_url.startsWith('https://')} onClick={fetchCert}>
          Fetch from gateway
        </Button>
        {form.lan_certs && (
          <Button size='xs' variant='subtle' color='gray' onClick={() => setForm({ ...form, lan_certs: '' })}>
            Clear
          </Button>
        )}
      </Group>
    </Stack>
  );
}

/** Routes kept verbatim on each gateway (from an import), and imported catch-alls. */
function KeptRoutes({ gateways, reload }: { gateways: Json[]; reload: () => void }) {
  const action = useAction();
  const rows = gateways.flatMap((g: Json) => [
    ...(g.static_routes ?? []).map((r: Json) => ({ g, kind: 'static', position: r.position, route: r.route })),
    ...(g.catch_all ? [{ g, kind: 'catch-all', position: null, route: g.catch_all }] : []),
  ]);
  const list = (v: unknown) => [v].flat().filter(Boolean).join(', ');
  return (
    <Section title='Kept routes'>
      {action.feedback}
      <Text size='sm' c='dimmed'>
        Routes the panel keeps as they are, from an import: globs, routes to backends that are not a server, and your own
        catch-all. On a managed gateway the panel writes its whole route list on every pass, so deleting one of these from
        Gate&apos;s config.yml has no effect: remove it here.
      </Text>
      {rows.length === 0 ? (
        <Text size='sm'>None.</Text>
      ) : (
        <Table striped>
          <Table.Thead>
            <Table.Tr>
              <Table.Th>Gateway</Table.Th>
              <Table.Th>Host</Table.Th>
              <Table.Th>Backend</Table.Th>
              <Table.Th>Kind</Table.Th>
              <Table.Th />
            </Table.Tr>
          </Table.Thead>
          <Table.Tbody>
            {rows.map((r) => (
              <Table.Tr key={`${r.g.uuid}-${r.kind}-${r.position}`}>
                <Table.Td>{r.g.name}</Table.Td>
                <Table.Td>{list(r.route.host)}</Table.Td>
                <Table.Td>{list(r.route.backend)}</Table.Td>
                <Table.Td>{r.kind}</Table.Td>
                <Table.Td>
                  <Button
                    size='xs'
                    variant='subtle'
                    color='red'
                    loading={action.busy}
                    onClick={() =>
                      window.confirm(
                        `Remove the route ${list(r.route.host)} from ${r.g.name}?` +
                          (r.g.mode === 'managed' ? ' The next pass removes it from the gateway.' : ''),
                      ) &&
                      action.run(async () => {
                        await api.del(
                          r.kind === 'static'
                            ? `/gateways/${r.g.uuid}/static-routes/${r.position}`
                            : `/gateways/${r.g.uuid}/catch-all`,
                        );
                        reload();
                      }, 'Route removed.')
                    }
                  >
                    Remove
                  </Button>
                </Table.Td>
              </Table.Tr>
            ))}
          </Table.Tbody>
        </Table>
      )}
    </Section>
  );
}

function Gateways() {
  const gateways = useLoad<Json[]>(() => api.get('/gateways'));
  const nodes = useLoad<Json[]>(() => api.get('/nodes'));
  const action = useAction();
  const [editing, setEditing] = useState<string | null>(null); // uuid or 'new'
  const [form, setForm] = useState({ ...emptyGateway });
  const [detail, setDetail] = useState<Json | null>(null);

  const locations = Array.from(
    new Map((nodes.data ?? []).map((n: Json) => [n.location_uuid, n.location])).entries(),
  ).map(([value, label]) => ({ value: value as string, label: label as string }));

  const edit = (g: Json | null) => {
    setEditing(g ? g.uuid : 'new');
    setForm(
      g
        ? {
            name: g.name,
            api_url: g.api_url,
            api_token: '',
            api_fallback_url: g.api_fallback_url ?? '',
            access_client_id: g.access_client_id ?? '',
            access_client_secret: '',
            lan_certs: g.lan_certs ?? '',
            fallback_enabled: g.fallback_enabled,
            upstream_address: g.upstream_address,
            egress_ips: g.egress_ips.join(', '),
            reach_mode: g.reach_mode,
            reach_nodes: g.reach_nodes,
            reach_locations: g.reach_locations,
          }
        : { ...emptyGateway },
    );
  };

  const save = () =>
    action
      .run(async () => {
        const body = {
          ...form,
          api_token: form.api_token === '' && editing !== 'new' ? undefined : form.api_token,
          access_client_secret:
            form.access_client_secret === '' && editing !== 'new' ? undefined : form.access_client_secret,
          egress_ips: form.egress_ips
            .split(/[\s,]+/)
            .map((s) => s.trim())
            .filter(Boolean),
        };
        if (editing === 'new') {
          const r = await api.post('/gateways', body);
          setDetail({ gateway: form.name, probe: r.probe });
        } else {
          await api.patch(`/gateways/${editing}`, body);
        }
        setEditing(null);
        gateways.reload();
      }, 'Gateway saved.')
      .then(() => undefined);

  return (
    <Stack>
      {action.feedback}
      <Section
        title='Gateways'
        right={
          <Button size='xs' onClick={() => edit(null)}>
            Add gateway
          </Button>
        }
      >
        <Text size='sm' c='dimmed'>
          A gateway starts in observe mode: its routes are compared but never written. Switching it to managed hands its whole
          route list to the panel.
        </Text>
        <LoadError error={gateways.error} />
        <Table striped>
          <Table.Thead>
            <Table.Tr>
              <Table.Th>Name</Table.Th>
              <Table.Th>API</Table.Th>
              <Table.Th>Upstream address</Table.Th>
              <Table.Th>Inbound</Table.Th>
              <Table.Th>Reach</Table.Th>
              <Table.Th>Mode</Table.Th>
              <Table.Th />
            </Table.Tr>
          </Table.Thead>
          <Table.Tbody>
            {(gateways.data ?? []).map((g: Json) => (
              <Table.Tr key={g.uuid}>
                <Table.Td>{g.name}</Table.Td>
                <Table.Td>
                  {g.api_url}
                  {g.has_token ? ' (token set)' : ''}
                  {g.api_fallback_url && (
                    <Text size='xs' c='dimmed' td={g.fallback_active ? undefined : 'line-through'}>
                      fallback {g.api_fallback_url}
                      {g.has_access_secret ? ' (Access token set)' : ''}
                    </Text>
                  )}
                  {g.fallback_off_reason && (
                    <Text size='xs' c='orange'>
                      fallback not used: {g.fallback_off_reason}
                    </Text>
                  )}
                  {g.lan_fingerprints?.length > 0 && (
                    <Text size='xs' c='dimmed' title={g.lan_fingerprints.join('\n')}>
                      LAN TLS, pinned {g.lan_fingerprints[0].slice(0, 23)}…
                      {g.lan_fingerprints.length > 1 ? ` (+${g.lan_fingerprints.length - 1})` : ''}
                    </Text>
                  )}
                  {g.api_channel === 'fallback' && (
                    <Badge miw='max-content' color='yellow' title='The primary API was unreachable in the last pass'>
                      via fallback
                    </Badge>
                  )}
                </Table.Td>
                <Table.Td>{g.upstream_address}</Table.Td>
                <Table.Td>
                  {g.detected?.inbound_mode ?? 'not probed'}
                  {g.detected?.inbound_mode === 'proxy' && (
                    <Text size='xs' c='dimmed'>
                      trusts {(g.detected?.trusted_proxies ?? []).join(', ')}
                    </Text>
                  )}
                </Table.Td>
                <Table.Td>{g.reach_mode}</Table.Td>
                <Table.Td>
                  <Badge miw='max-content' color={g.mode === 'managed' ? 'green' : 'gray'}>{g.mode}</Badge>
                </Table.Td>
                <Table.Td>
                  <Group gap={4}>
                    <Button size='xs' variant='subtle' onClick={() => edit(g)}>
                      Edit
                    </Button>
                    <Button
                      size='xs'
                      variant='subtle'
                      loading={action.busy}
                      onClick={() =>
                        action.run(async () => {
                          setDetail({ gateway: g.name, probe: await api.post(`/gateways/${g.uuid}/probe`) });
                          gateways.reload();
                        })
                      }
                    >
                      Probe
                    </Button>
                    <Button
                      size='xs'
                      variant='subtle'
                      loading={action.busy}
                      onClick={() =>
                        action.run(async () => setDetail({ gateway: g.name, diff: await api.get(`/gateways/${g.uuid}/diff`) }))
                      }
                    >
                      Diff
                    </Button>
                    <Button
                      size='xs'
                      variant='subtle'
                      color={g.mode === 'managed' ? 'gray' : 'green'}
                      onClick={() => {
                        const mode = g.mode === 'managed' ? 'observe' : 'managed';
                        const msg =
                          mode === 'managed'
                            ? `Manage ${g.name}? The panel will replace its entire lite.routes list on the next pass. Check the diff first.`
                            : `Stop managing ${g.name}? Its routes are left as they are.`;
                        if (window.confirm(msg))
                          action.run(async () => {
                            try {
                              await api.post(`/gateways/${g.uuid}/mode`, { mode });
                            } catch (e) {
                              // 409: routes the panel does not know about would be dropped
                              const dropped: string[] | undefined = (e as Json)?.response?.data?.dropped;
                              if (!dropped) throw e;
                              const ok = window.confirm(
                                `${g.name} has routes the panel does not know about. Managing it removes them:\n\n` +
                                  `${dropped.join('\n')}\n\nUse the Import tab to keep them. Remove them anyway?`,
                              );
                              if (!ok) return;
                              await api.post(`/gateways/${g.uuid}/mode`, { mode, confirm_dropped: true });
                            }
                            gateways.reload();
                          });
                      }}
                    >
                      {g.mode === 'managed' ? 'Observe' : 'Manage'}
                    </Button>
                    <Button
                      size='xs'
                      variant='subtle'
                      color='red'
                      onClick={() =>
                        window.confirm(`Remove ${g.name} from the panel? Its live routes are not touched.`) &&
                        action.run(async () => {
                          await api.del(`/gateways/${g.uuid}`);
                          gateways.reload();
                        })
                      }
                    >
                      Remove
                    </Button>
                  </Group>
                </Table.Td>
              </Table.Tr>
            ))}
          </Table.Tbody>
        </Table>
      </Section>

      <KeptRoutes gateways={gateways.data ?? []} reload={gateways.reload} />

      {editing && (
        <Section title={editing === 'new' ? 'Add gateway' : `Edit ${form.name}`}>
          <Group grow>
            <TextInput label='Name' value={form.name} onChange={(e) => setForm({ ...form, name: e.currentTarget.value })} />
            <TextInput
              label='API URL'
              description='Primary: the tailnet (http://100.x.y.z:8444) or a LAN with self-signed TLS (https://10.0.0.5:8446)'
              value={form.api_url}
              onChange={(e) => setForm({ ...form, api_url: e.currentTarget.value })}
            />
            <PasswordInput
              label='API token'
              placeholder={editing === 'new' ? 'none' : 'unchanged'}
              value={form.api_token}
              onChange={(e) => setForm({ ...form, api_token: e.currentTarget.value })}
            />
          </Group>
          <LanCertificate form={form} setForm={setForm} />
          <Switch
            label='Use the fallback when the primary cannot be reached'
            description='Turning it off keeps the fallback URL and Access credentials, but the panel never uses them.'
            checked={form.fallback_enabled}
            onChange={(e) => setForm({ ...form, fallback_enabled: e.currentTarget.checked })}
          />
          <Group grow>
            <TextInput
              label='Fallback API URL'
              description='Optional https:// URL, used only when the primary cannot be reached'
              placeholder='none'
              value={form.api_fallback_url}
              onChange={(e) => setForm({ ...form, api_fallback_url: e.currentTarget.value })}
            />
            <TextInput
              label='Access client ID'
              description='Cloudflare Access service token, for a fallback behind a Cloudflare Tunnel'
              placeholder='none'
              value={form.access_client_id}
              onChange={(e) => setForm({ ...form, access_client_id: e.currentTarget.value })}
            />
            <PasswordInput
              label='Access client secret'
              placeholder={editing === 'new' ? 'none' : 'unchanged'}
              value={form.access_client_secret}
              onChange={(e) => setForm({ ...form, access_client_secret: e.currentTarget.value })}
            />
          </Group>
          <Group grow>
            <TextInput
              label='Upstream address'
              description='host:port other gateways dial to reach this one'
              value={form.upstream_address}
              onChange={(e) => setForm({ ...form, upstream_address: e.currentTarget.value })}
            />
            <TextInput
              label='Egress IPs'
              description='Source addresses of its outgoing connections (checked against trusted proxies)'
              value={form.egress_ips}
              onChange={(e) => setForm({ ...form, egress_ips: e.currentTarget.value })}
            />
          </Group>
          <Group grow>
            <Select
              label='Reaches nodes directly'
              data={[
                { value: 'none', label: 'none (forwards to other gateways)' },
                { value: 'all', label: 'all nodes' },
                { value: 'some', label: 'some nodes / locations' },
              ]}
              value={form.reach_mode}
              onChange={(v) => setForm({ ...form, reach_mode: v ?? 'none' })}
            />
            {form.reach_mode === 'some' && (
              <>
                <MultiSelect
                  label='Nodes'
                  data={(nodes.data ?? []).map((n: Json) => ({ value: n.uuid, label: n.name }))}
                  value={form.reach_nodes}
                  onChange={(v) => setForm({ ...form, reach_nodes: v })}
                />
                <MultiSelect
                  label='Locations'
                  data={locations}
                  value={form.reach_locations}
                  onChange={(v) => setForm({ ...form, reach_locations: v })}
                />
              </>
            )}
          </Group>
          <Group>
            <Button loading={action.busy} onClick={save}>
              Save
            </Button>
            <Button variant='subtle' onClick={() => setEditing(null)}>
              Cancel
            </Button>
          </Group>
        </Section>
      )}

      {detail && (
        <Section
          title={`${detail.gateway}: ${detail.diff ? 'live vs next pass' : 'probe'}`}
          right={
            <Button size='xs' variant='subtle' onClick={() => setDetail(null)}>
              Close
            </Button>
          }
        >
          {detail.probe && <Code block>{JSON.stringify(detail.probe, null, 2)}</Code>}
          {detail.diff && (
            <>
              <Text size='sm'>{detail.diff.outcome?.action}</Text>
              <Group grow align='start'>
                <Stack gap={4}>
                  <Text fw={500}>Live</Text>
                  <Code block>{JSON.stringify(detail.diff.live, null, 2)}</Code>
                </Stack>
                <Stack gap={4}>
                  <Text fw={500}>Next pass</Text>
                  <Code block>{JSON.stringify(detail.diff.desired, null, 2)}</Code>
                </Stack>
              </Group>
            </>
          )}
        </Section>
      )}
    </Stack>
  );
}

// ---- topology: links, targets, zones, nodes ------------------------------------

function Topology() {
  const gateways = useLoad<Json[]>(() => api.get('/gateways'));
  const links = useLoad<Json[]>(() => api.get('/links'));
  const targets = useLoad<Json[]>(() => api.get('/targets'));
  const zones = useLoad<Json[]>(() => api.get('/zones'));
  const nodes = useLoad<Json[]>(() => api.get('/nodes'));
  const action = useAction();
  const [draft, setDraft] = useState<Json[] | null>(null);
  const [newTarget, setNewTarget] = useState({ name: '', gateways: [] as string[] });
  const [newZone, setNewZone] = useState({ name: '', cf_zone_id: '', default_target_uuid: '', is_default: false });

  const gwOptions = (gateways.data ?? []).map((g: Json) => ({ value: g.uuid, label: g.name }));
  const rows: Json[] = draft ?? links.data ?? [];

  return (
    <Stack>
      {action.feedback}
      <Section
        title='Links (gateway → gateway)'
        right={
          <Group>
            <Button
              size='xs'
              variant='light'
              onClick={() => setDraft([...rows, { from_gateway: '', to_gateway: '', priority: 0 }])}
            >
              Add link
            </Button>
            <Button
              size='xs'
              disabled={!draft}
              loading={action.busy}
              onClick={() =>
                action
                  .run(() => api.put('/links', rows.filter((r) => r.from_gateway && r.to_gateway)), 'Links saved.')
                  .then((ok) => {
                    if (ok) {
                      setDraft(null);
                      links.reload();
                    }
                  })
              }
            >
              Save links
            </Button>
          </Group>
        }
      >
        <Text size='sm' c='dimmed'>
          A link sends hostnames the source gateway cannot route itself to the target gateway, with a PROXY header. The target
          must be a PROXY-mode gateway that trusts the source's egress IPs; links into direct-mode gateways are refused because
          players' addresses would be lost. Lower priority is preferred.
        </Text>
        <Table>
          <Table.Tbody>
            {rows.map((l: Json, i: number) => (
              <Table.Tr key={i}>
                <Table.Td>
                  <Select
                    size='xs'
                    data={gwOptions}
                    value={l.from_gateway || null}
                    onChange={(v) => setDraft(rows.map((r, j) => (j === i ? { ...r, from_gateway: v ?? '' } : r)))}
                  />
                </Table.Td>
                <Table.Td>→</Table.Td>
                <Table.Td>
                  <Select
                    size='xs'
                    data={gwOptions}
                    value={l.to_gateway || null}
                    onChange={(v) => setDraft(rows.map((r, j) => (j === i ? { ...r, to_gateway: v ?? '' } : r)))}
                  />
                </Table.Td>
                <Table.Td>
                  <NumberInput
                    size='xs'
                    w={90}
                    value={l.priority}
                    onChange={(v) => setDraft(rows.map((r, j) => (j === i ? { ...r, priority: Number(v) || 0 } : r)))}
                  />
                </Table.Td>
                <Table.Td>
                  <Button size='xs' variant='subtle' color='red' onClick={() => setDraft(rows.filter((_, j) => j !== i))}>
                    Remove
                  </Button>
                </Table.Td>
              </Table.Tr>
            ))}
          </Table.Tbody>
        </Table>
      </Section>

      <Section title='Edge targets'>
        <Text size='sm' c='dimmed'>
          DNS names you manage yourself (A/AAAA records pointing at ingress gateways). Hostname records become DNS-only
          CNAMEs to one of these.
        </Text>
        <Table>
          <Table.Tbody>
            {(targets.data ?? []).map((t: Json) => (
              <Table.Tr key={t.uuid}>
                <Table.Td>{t.name}</Table.Td>
                <Table.Td>
                  <MultiSelect
                    size='xs'
                    data={gwOptions}
                    value={t.gateways}
                    onChange={(v) =>
                      action.run(async () => {
                        await api.put(`/targets/${t.uuid}`, { name: t.name, gateways: v });
                        targets.reload();
                      })
                    }
                  />
                </Table.Td>
                <Table.Td>
                  <Button
                    size='xs'
                    variant='subtle'
                    color='red'
                    onClick={() =>
                      action.run(async () => {
                        await api.del(`/targets/${t.uuid}`);
                        targets.reload();
                      })
                    }
                  >
                    Remove
                  </Button>
                </Table.Td>
              </Table.Tr>
            ))}
          </Table.Tbody>
        </Table>
        <Group align='end'>
          <TextInput
            label='Name'
            placeholder='edge-eu.play.example.com'
            value={newTarget.name}
            onChange={(e) => setNewTarget({ ...newTarget, name: e.currentTarget.value })}
          />
          <MultiSelect
            label='Ingress gateways'
            w={300}
            data={gwOptions}
            value={newTarget.gateways}
            onChange={(v) => setNewTarget({ ...newTarget, gateways: v })}
          />
          <Button
            loading={action.busy}
            onClick={() =>
              action
                .run(() => api.post('/targets', newTarget), 'Edge target added.')
                .then((ok) => {
                  if (ok) {
                    setNewTarget({ name: '', gateways: [] });
                    targets.reload();
                  }
                })
            }
          >
            Add
          </Button>
        </Group>
      </Section>

      <Section title='Zones'>
        <Text size='sm' c='dimmed'>
          Hostnames under a zone get Cloudflare records; others are left to you (shown as external). The default zone is used
          for generated hostnames.
        </Text>
        <Table>
          <Table.Tbody>
            {(zones.data ?? []).map((z: Json) => (
              <Table.Tr key={z.name}>
                <Table.Td>
                  {z.name} {z.is_default && <Badge size='xs'>default</Badge>}
                </Table.Td>
                <Table.Td>{z.cf_zone_id}</Table.Td>
                <Table.Td>{(targets.data ?? []).find((t: Json) => t.uuid === z.default_target_uuid)?.name}</Table.Td>
                <Table.Td>
                  <Button
                    size='xs'
                    variant='subtle'
                    color='red'
                    onClick={() =>
                      action.run(async () => {
                        await api.del(`/zones/${encodeURIComponent(z.name)}`);
                        zones.reload();
                      })
                    }
                  >
                    Remove
                  </Button>
                </Table.Td>
              </Table.Tr>
            ))}
          </Table.Tbody>
        </Table>
        <Group align='end'>
          <TextInput
            label='Zone'
            placeholder='play.example.com'
            value={newZone.name}
            onChange={(e) => setNewZone({ ...newZone, name: e.currentTarget.value })}
          />
          <TextInput
            label='Cloudflare zone id'
            placeholder='looked up if empty'
            value={newZone.cf_zone_id}
            onChange={(e) => setNewZone({ ...newZone, cf_zone_id: e.currentTarget.value })}
          />
          <Select
            label='Default edge target'
            data={(targets.data ?? []).map((t: Json) => ({ value: t.uuid, label: t.name }))}
            value={newZone.default_target_uuid || null}
            onChange={(v) => setNewZone({ ...newZone, default_target_uuid: v ?? '' })}
          />
          <Checkbox
            label='Default zone'
            checked={newZone.is_default}
            onChange={(e) => setNewZone({ ...newZone, is_default: e.currentTarget.checked })}
          />
          <Button
            loading={action.busy}
            onClick={() =>
              action
                .run(() => api.post('/zones', newZone), 'Zone added.')
                .then((ok) => {
                  if (ok) {
                    setNewZone({ name: '', cf_zone_id: '', default_target_uuid: '', is_default: false });
                    zones.reload();
                  }
                })
            }
          >
            Add
          </Button>
        </Group>
      </Section>

      <Section title='Node addresses'>
        <Text size='sm' c='dimmed'>
          Gateways dial a server's allocation IP, or its alias. Set an address here when gateways must reach a node some
          other way (for example allocations on 0.0.0.0, or a private network).
        </Text>
        <Table>
          <Table.Tbody>
            {(nodes.data ?? []).map((n: Json) => (
              <Table.Tr key={n.uuid}>
                <Table.Td>{n.name}</Table.Td>
                <Table.Td>{n.location}</Table.Td>
                <Table.Td>
                  <TextInput
                    size='xs'
                    placeholder='allocation IP'
                    defaultValue={n.gate_backend_host ?? ''}
                    onBlur={(e) => {
                      const v = e.currentTarget.value;
                      if (v !== (n.gate_backend_host ?? ''))
                        action.run(async () => {
                          await api.put(`/nodes/${n.uuid}`, { gate_backend_host: v });
                          nodes.reload();
                        }, `Saved ${n.name}.`);
                    }}
                  />
                </Table.Td>
              </Table.Tr>
            ))}
          </Table.Tbody>
        </Table>
      </Section>
    </Stack>
  );
}

// ---- import ------------------------------------------------------------------

function Import() {
  const action = useAction();
  const [scan, setScan] = useState<Json | null>(null);
  const [force, setForce] = useState(false);
  const plan = scan?.plan;

  return (
    <Stack>
      {action.feedback}
      <Section
        title='Import an existing setup'
        right={
          <Button size='xs' loading={action.busy} onClick={() => action.run(async () => setScan(await api.post('/import/scan')))}>
            Scan gateways
          </Button>
        }
      >
        <Text size='sm' c='dimmed'>
          Reads the live routes of every registered gateway and matches them to servers. Nothing is changed until you commit;
          gateways stay in observe mode until you switch each one to managed. Imported hostnames adopt existing Cloudflare
          CNAMEs and convert A/AAAA records that point at their edge target to a CNAME.
        </Text>
      </Section>
      {scan && (
        <>
          {(scan.warnings ?? []).map((w: string) => (
            <Alert key={w} color='yellow'>
              {w}
            </Alert>
          ))}
          <Section title={`Hostnames (${plan.hostnames.length})`}>
            <Table>
              <Table.Tbody>
                {plan.hostnames.map((h: Json) => (
                  <Table.Tr key={h.hostname}>
                    <Table.Td>{h.hostname}</Table.Td>
                    <Table.Td>{h.server_name}</Table.Td>
                    <Table.Td>{h.target}</Table.Td>
                    <Table.Td>
                      {(h.notes ?? []).map((n: string) => (
                        <Text key={n} size='xs'>
                          {n}
                        </Text>
                      ))}
                    </Table.Td>
                  </Table.Tr>
                ))}
              </Table.Tbody>
            </Table>
          </Section>
          <Section title='Kept as static routes'>
            {Object.entries(plan.statics ?? {}).flatMap(([gw, rows]: [string, Json]) =>
              rows.map((r: Json, i: number) => (
                <Text key={`${gw}-${i}`} size='sm'>
                  {gw}: {[r.route.host].flat().join(', ')} → {[r.route.backend].flat().join(', ')} ({r.reason})
                </Text>
              )),
            )}
            <Text size='sm' c='dimmed'>
              Your own catch-all (<code>host: '*'</code>) kept on: {Object.keys(plan.catch_alls ?? {}).join(', ') || 'none'}. The
              panel adds none: without one, Gate closes connections for unknown addresses without answering.
            </Text>
          </Section>
          <Section title='Needs attention'>
            {(plan.skipped ?? []).length === 0 && <Text size='sm'>Nothing.</Text>}
            {(plan.skipped ?? []).map((s: Json, i: number) => (
              <Text key={i} size='sm' c={s.kind === 'blocked' ? 'red' : undefined}>
                [{s.kind}] {s.host} on {s.gateway}: {s.reason}
              </Text>
            ))}
            <Text size='sm'>
              Servers left in the pending queue for an admin: {(scan.servers_without_hostname ?? []).join(', ') || 'none'}
            </Text>
          </Section>
          <Group>
            {!scan.committable && (
              <Checkbox
                label='Commit anyway (blocked routes are dropped once their gateways are managed)'
                checked={force}
                onChange={(e) => setForce(e.currentTarget.checked)}
              />
            )}
            <Button
              loading={action.busy}
              disabled={!scan.committable && !force}
              onClick={() =>
                action.run(async () => {
                  const r = await api.post('/import/commit', { force });
                  setScan(null);
                  return r;
                }, 'Imported. Review each gateway\'s diff, then switch it to managed.')
              }
            >
              Commit import
            </Button>
          </Group>
        </>
      )}
    </Stack>
  );
}

// ---- settings ----------------------------------------------------------------

function Settings() {
  const loaded = useLoad<Json>(() => api.get('/settings'));
  const action = useAction();
  const [general, setGeneral] = useState<Json | null>(null);
  const [token, setToken] = useState('');

  useEffect(() => {
    if (loaded.data) setGeneral(loaded.data.general);
  }, [loaded.data]);

  if (!general) return <LoadError error={loaded.error} />;
  const r = general.render;
  const setRender = (k: string, v: unknown) => setGeneral({ ...general, render: { ...r, [k]: v } });

  return (
    <Stack>
      {action.feedback}
      <Section title='Cloudflare'>
        <PasswordInput
          label='API token'
          description='Needs Zone → DNS: Edit and Zone → Zone: Read on the zones you configure.'
          placeholder={loaded.data?.has_cloudflare_api_token ? 'set (leave empty to keep)' : 'not set'}
          value={token}
          onChange={(e) => setToken(e.currentTarget.value)}
        />
        <TextInput
          label='API base URL'
          description='Changing it requires entering the token again.'
          value={general.cloudflare_api_base}
          onChange={(e) => setGeneral({ ...general, cloudflare_api_base: e.currentTarget.value })}
        />
        <TextInput
          label='Installation id'
          description={
            'Tags the DNS records this panel owns (comment "calagopus-gate:<id>:…"). Records with another id are never ' +
            'modified, so a staging panel can share a zone with production. Set in the gate_meta table.'
          }
          value={loaded.data?.instance_id ?? ''}
          readOnly
        />
      </Section>
      <LanClient />
      <Section title='Fallback channels'>
        <Text size='sm'>
          Kinds of fallback the panel may use when a gateway's primary channel is down. A kind that is off is never used and
          cannot be configured on a gateway; stored fallbacks of that kind are kept and work again when it is turned back
          on. A fallback with a Cloudflare Access service token counts as a Cloudflare Tunnel.
        </Text>
        <Switch
          label='Cloudflare Tunnel fallbacks'
          description='Cloudflare decrypts this traffic, including the API token.'
          checked={general.fallbacks?.cloudflare_tunnel ?? true}
          onChange={(e) =>
            setGeneral({ ...general, fallbacks: { ...general.fallbacks, cloudflare_tunnel: e.currentTarget.checked } })
          }
        />
        <Switch
          label='Public HTTPS fallbacks'
          description='Needs an open port on the gateway, restricted to the panel by IP.'
          checked={general.fallbacks?.public_https ?? true}
          onChange={(e) =>
            setGeneral({ ...general, fallbacks: { ...general.fallbacks, public_https: e.currentTarget.checked } })
          }
        />
      </Section>
      <Section title='Hostnames and sync'>
        <NumberInput
          label='Minutes a new server waits for an admin before a hostname is generated'
          description='0 waits for an admin forever.'
          min={0}
          value={general.hostname_grace_minutes}
          onChange={(v) => setGeneral({ ...general, hostname_grace_minutes: Number(v) || 0 })}
        />
        <NumberInput
          label='Seconds between background passes'
          min={5}
          max={3600}
          value={general.sync_interval_secs}
          onChange={(v) => setGeneral({ ...general, sync_interval_secs: Number(v) || 30 })}
        />
        <NumberInput
          label='Removal limit'
          description='Most routes a gateway, or DNS records a zone, may lose in one background pass. Larger removals wait for confirmation on the Overview tab.'
          min={0}
          value={general.removal_limit}
          onChange={(v) => setGeneral({ ...general, removal_limit: Math.max(0, Number(v) || 0) })}
        />
        <Switch
          label="Write applied routes to the gateways' config files"
          checked={general.persist}
          onChange={(e) => setGeneral({ ...general, persist: e.currentTarget.checked })}
        />
        <TextInput
          label='Reserved names'
          description='Comma-separated labels or hostnames that cannot be assigned.'
          value={(r.reserved_names ?? []).join(', ')}
          onChange={(e) =>
            setRender(
              'reserved_names',
              e.currentTarget.value
                .split(',')
                .map((s) => s.trim())
                .filter(Boolean),
            )
          }
        />
      </Section>
      <Section title='Messages'>
        <Text size='sm' c='dimmed'>
          Shown in the server list. {'{server}'} and {'{hostname}'} are replaced.
        </Text>
        {['offline_motd', 'suspended_motd', 'installing_motd'].map((k) => (
          <TextInput key={k} label={k.replace(/_/g, ' ')} value={r[k] ?? ''} onChange={(e) => setRender(k, e.currentTarget.value)} />
        ))}
      </Section>
      <Group>
        <Button
          loading={action.busy}
          onClick={() =>
            action.run(async () => {
              await api.put('/settings', { general, cloudflare_api_token: token === '' ? undefined : token });
              setToken('');
              loaded.reload();
            }, 'Settings saved.')
          }
        >
          Save settings
        </Button>
      </Group>
    </Stack>
  );
}

// ---- page --------------------------------------------------------------------

export default function AdminPage() {
  const [tab, setTab] = useState<string | null>('overview');
  return (
    <Tabs value={tab} onChange={setTab} keepMounted={false}>
      <Tabs.List mb='md'>
        <Tabs.Tab value='overview'>Overview</Tabs.Tab>
        <Tabs.Tab value='hostnames'>Hostnames</Tabs.Tab>
        <Tabs.Tab value='types'>Server types</Tabs.Tab>
        <Tabs.Tab value='gateways'>Gateways</Tabs.Tab>
        <Tabs.Tab value='topology'>Topology</Tabs.Tab>
        <Tabs.Tab value='import'>Import</Tabs.Tab>
        <Tabs.Tab value='settings'>Settings</Tabs.Tab>
      </Tabs.List>
      <Tabs.Panel value='overview'>
        <Overview goTo={setTab} />
      </Tabs.Panel>
      <Tabs.Panel value='hostnames'>
        <Hostnames />
      </Tabs.Panel>
      <Tabs.Panel value='types'>
        <ServerTypes />
      </Tabs.Panel>
      <Tabs.Panel value='gateways'>
        <Gateways />
      </Tabs.Panel>
      <Tabs.Panel value='topology'>
        <Topology />
      </Tabs.Panel>
      <Tabs.Panel value='import'>
        <Import />
      </Tabs.Panel>
      <Tabs.Panel value='settings'>
        <Settings />
      </Tabs.Panel>
    </Tabs>
  );
}
