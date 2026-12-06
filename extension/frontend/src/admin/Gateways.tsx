import { Badge, Button, Code, Group, MultiSelect, PasswordInput, Select, Stack, Table, Text, Textarea, TextInput } from '@mantine/core';
import { useState } from 'react';
import { api, type Json } from '../api.ts';
import { LoadError, Section, useAction, useLoad } from '../ui.tsx';

const emptyGateway = {
  name: '',
  api_url: '',
  api_token: '',
  lan_certs: '',
  upstream_address: '',
  egress_ips: '',
  reach_mode: 'none',
  reach_nodes: [] as string[],
  reach_locations: [] as string[],
};

// LAN TLS (D17): the gateway's self-signed certificate, the only one the
// panel accepts on the API URL. Fetched and confirmed by fingerprint, or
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
        description="Self-signed certificate(s) from the gateway's lan/gateway.crt. When set, the panel accepts only these on the API URL and the panel presents its client certificate (Settings). Leave empty for a URL with a public certificate."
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

export default function Gateways() {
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
            lan_certs: g.lan_certs ?? '',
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
                  {g.detected?.api && (
                    <Text size='xs' c='dimmed'>
                      {g.detected.api === 'agent' ? 'gate-agent (edits config.yml)' : "Gate's API (older kit)"}
                    </Text>
                  )}
                  {g.lan_fingerprints?.length > 0 && (
                    <Text size='xs' c='dimmed' title={g.lan_fingerprints.join('\n')}>
                      LAN TLS, pinned {g.lan_fingerprints[0].slice(0, 23)}…
                      {g.lan_fingerprints.length > 1 ? ` (+${g.lan_fingerprints.length - 1})` : ''}
                    </Text>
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
              description="gate-agent's address: the tailnet (http://100.x.y.z:8444) or a LAN with self-signed TLS (https://10.0.0.5:8446)"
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
