import { Badge, Button, Group, Select, Stack, Table, Text, TextInput } from '@mantine/core';
import { useEffect, useState } from 'react';
import { api, type Json } from '../api.ts';
import { AssignFields, HostnameLimit } from '../HostnameForm.tsx';
import { LoadError, Section, stateColor, useAction, useLoad, when } from '../ui.tsx';

export default function Hostnames() {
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
        <AssignFields
          server={server?.uuid ?? null}
          allocations={selected?.allocations ?? []}
          targets={targets}
          disabled={selected?.routing?.routing === 'exclude'}
          action={action}
          onAssigned={() => {
            servers.reload();
            onDone();
          }}
        />
      </Group>
      {selected?.routing?.routing === 'exclude' && (
        <Text size='sm' c='dimmed'>
          {selected.name} is excluded from hostname routing ({selected.routing.reason}). Change it on the Server types
          tab or the server's Hostnames tab.
        </Text>
      )}
      {selected && <HostnameLimit server={selected} action={action} onSaved={servers.reload} />}
    </Section>
  );
}
