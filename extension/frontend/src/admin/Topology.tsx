import { Badge, Button, Checkbox, Group, MultiSelect, NumberInput, Select, Stack, Table, Text, TextInput } from '@mantine/core';
import { useState } from 'react';
import { api, type Json } from '../api.ts';
import { Section, useAction, useLoad } from '../ui.tsx';

export default function Topology() {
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
