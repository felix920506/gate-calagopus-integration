import { Alert, Badge, Button, Group, NumberInput, Select, Stack, Table, Text, TextInput } from '@mantine/core';
import { useState } from 'react';
import { api, type Json } from './api.ts';
import { ServerRouting } from './ServerTypes.tsx';
import { LoadError, Section, stateColor, useAction, useLoad, when } from './ui.tsx';

// "Hostnames" tab on the admin's server page: assign right after creating a
// server (D4), generate, remove, and change the server's hostname limit.
export default function AdminServerHostnames({ server }: { server: { uuid: string } }) {
  const info = useLoad<Json[]>(() => api.get('/servers', { search: server.uuid }), [server.uuid]);
  const hostnames = useLoad<Json[]>(() => api.get('/hostnames', { server: server.uuid }), [server.uuid]);
  const pending = useLoad<Json[]>(() => api.get('/pending'));
  const targets = useLoad<Json[]>(() => api.get('/targets'));
  const action = useAction();
  const [hostname, setHostname] = useState('');
  const [target, setTarget] = useState<string | null>(null);
  const [allocation, setAllocation] = useState<string | null>(null);

  const s = (info.data ?? [])[0];
  const waiting = (pending.data ?? []).find((p: Json) => p.server_uuid === server.uuid);
  const reload = () => {
    info.reload();
    hostnames.reload();
    pending.reload();
  };
  const full = s && s.hostnames >= s.hostname_limit;
  const excluded = s?.routing?.routing === 'exclude';

  return (
    <Stack>
      <LoadError error={info.error ?? hostnames.error} />
      {action.feedback}
      {s && <ServerRouting server={server.uuid} info={s} onChange={reload} />}
      {waiting && !excluded && (
        <Alert color='yellow' title='Waiting for a hostname'>
          <Stack gap='xs'>
            <Text size='sm'>
              {waiting.deadline
                ? `If no hostname is assigned, ${waiting.would_generate ?? 'one'} is generated at ${when(waiting.deadline)}.`
                : 'Nothing is generated automatically; assign a hostname or generate one.'}
            </Text>
            {waiting.note && (
              <Text size='xs' c='dimmed'>
                {waiting.note}
              </Text>
            )}
            <Group>
              <Button
                size='xs'
                disabled={!waiting.would_generate}
                loading={action.busy}
                onClick={() =>
                  action.run(async () => {
                    await api.post(`/pending/${server.uuid}/generate`);
                    reload();
                  }, `Generated ${waiting.would_generate}.`)
                }
              >
                Generate {waiting.would_generate ?? ''}
              </Button>
            </Group>
          </Stack>
        </Alert>
      )}

      <Section title='Hostnames'>
        {(hostnames.data ?? []).length === 0 ? (
          <Text size='sm'>This server has no hostname.</Text>
        ) : (
          <Table>
            <Table.Thead>
              <Table.Tr>
                <Table.Th>Hostname</Table.Th>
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
                      {h.source}, via {h.target}
                      {h.allocation_uuid ? ', pinned allocation' : ''}
                    </Text>
                  </Table.Td>
                  <Table.Td>
                    <Badge miw='max-content' color={h.live ? 'green' : 'yellow'}>{h.live ? 'live' : 'not live'}</Badge>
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
                        window.confirm(`Remove ${h.hostname}? Its route and DNS record are removed on the next pass.`) &&
                        action.run(async () => {
                          await api.del(`/hostnames/${h.uuid}`);
                          reload();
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
        )}
        {s && (
          <Group align='end'>
            <Text size='sm'>
              {s.hostnames} of {s.hostname_limit} hostname(s) used.
            </Text>
            <NumberInput
              size='xs'
              w={140}
              min={0}
              max={64}
              label='Hostname limit'
              defaultValue={s.hostname_limit}
              key={`${s.uuid}-${s.hostname_limit}`}
              onBlur={(e) => {
                const limit = Number(e.currentTarget.value);
                if (limit !== s.hostname_limit)
                  action.run(async () => {
                    await api.put(`/servers/${server.uuid}/limit`, { limit });
                    info.reload();
                  }, 'Limit saved.');
              }}
            />
          </Group>
        )}
      </Section>

      <Section title='Assign a hostname'>
        {excluded && (
          <Text size='sm' c='dimmed'>
            This server is excluded from hostname routing. Set its routing to Route to assign one.
          </Text>
        )}
        {full && (
          <Text size='sm' c='dimmed'>
            The server is at its hostname limit; raise the limit or remove a hostname first.
          </Text>
        )}
        <Group align='end'>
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
            data={(targets.data ?? []).map((t: Json) => ({ value: t.uuid, label: t.name }))}
            value={target}
            onChange={setTarget}
          />
          <Select
            label='Allocation'
            clearable
            placeholder='follow primary'
            w={200}
            data={(s?.allocations ?? []).map((a: Json) => ({
              value: a.uuid,
              label: `${a.ip}:${a.port}${a.primary ? ' (primary)' : ''}`,
            }))}
            value={allocation}
            onChange={setAllocation}
          />
          <Button
            loading={action.busy}
            disabled={!hostname || full || excluded}
            onClick={() =>
              action
                .run(
                  () =>
                    api.post('/hostnames', {
                      server: server.uuid,
                      hostname,
                      target_uuid: target,
                      allocation_uuid: allocation,
                    }),
                  `Assigned ${hostname}. DNS follows once every ingress gateway carries it.`,
                )
                .then((ok) => {
                  if (ok) {
                    setHostname('');
                    reload();
                  }
                })
            }
          >
            Assign
          </Button>
        </Group>
      </Section>
    </Stack>
  );
}
