import { Alert, Badge, Group, Select, Table, Text } from '@mantine/core';
import { api, type Json } from './api.ts';
import { LoadError, Section, useAction, useLoad } from './ui.tsx';

// Which servers get hostnames (STUDY D16). Gate routes Minecraft Java only;
// every egg is classified automatically and an admin can override the result
// per egg (here) or per server (the server's Hostnames tab).

export const routingOptions = [
  { value: 'auto', label: 'Automatic' },
  { value: 'route', label: 'Route' },
  { value: 'exclude', label: 'Exclude' },
];

export function RoutingBadge({ routing }: { routing: string }) {
  return (
    <Badge miw='max-content' color={routing === 'route' ? 'green' : 'gray'}>
      {routing === 'route' ? 'routed' : 'excluded'}
    </Badge>
  );
}

export default function ServerTypes() {
  const eggs = useLoad<Json[]>(() => api.get('/eggs'));
  const action = useAction();

  return (
    <Section title='Server types'>
      <Text size='sm'>
        Gate routes Minecraft Java servers and Java proxies only. Servers on eggs that are excluded are not queued for a
        hostname, never get a generated one, and cannot be assigned one. Each egg is classified from its features,
        startup message, name and images; override the result where it is wrong. A single server can also be overridden
        on its Hostnames tab. Hostnames a server already has keep routing while it is excluded only by detection; when
        an admin excludes it (here or on the server), they stop routing and their DNS records are kept.
      </Text>
      {action.feedback}
      <LoadError error={eggs.error} />
      <Table striped>
        <Table.Thead>
          <Table.Tr>
            <Table.Th>Egg</Table.Th>
            <Table.Th>Detected</Table.Th>
            <Table.Th>Routing</Table.Th>
            <Table.Th>Servers</Table.Th>
          </Table.Tr>
        </Table.Thead>
        <Table.Tbody>
          {(eggs.data ?? []).map((e: Json) => (
            <Table.Tr key={e.uuid}>
              <Table.Td>
                {e.name}
                <Text size='xs' c='dimmed'>
                  {e.nest}
                </Text>
              </Table.Td>
              <Table.Td>
                <RoutingBadge routing={e.detected.routing} />
                <Text size='xs' c='dimmed'>
                  {e.detected.reason}
                </Text>
              </Table.Td>
              <Table.Td>
                <Group gap='xs' wrap='nowrap'>
                  <Select
                    size='xs'
                    w={130}
                    aria-label={`Routing for ${e.name}`}
                    data={routingOptions}
                    value={e.override ?? 'auto'}
                    allowDeselect={false}
                    onChange={(v) =>
                      v &&
                      action.run(async () => {
                        const r = await api.put(`/eggs/${e.uuid}/routing`, { routing: v === 'auto' ? null : v });
                        eggs.reload();
                        return r;
                      }, `Saved routing for ${e.name}.`)
                    }
                  />
                  {e.override && <RoutingBadge routing={e.routing} />}
                </Group>
              </Table.Td>
              <Table.Td>
                {e.servers}
                {e.routing === 'exclude' && e.servers_with_hostnames > 0 && (
                  <Text size='xs' c='orange'>
                    {e.servers_with_hostnames} with hostnames
                    {e.override === 'exclude' ? ' (not routed, records kept)' : ' (still routed)'}
                  </Text>
                )}
              </Table.Td>
            </Table.Tr>
          ))}
        </Table.Tbody>
      </Table>
    </Section>
  );
}

// Routing control for one server, used on the server's admin Hostnames tab.
export function ServerRouting({ server, info, onChange }: { server: string; info: Json; onChange: () => void }) {
  const action = useAction();
  const d = info?.routing;
  if (!d) return null;
  const value = d.source === 'server' ? d.routing : 'auto';
  return (
    <Section title='Routing'>
      {action.feedback}
      <Group align='end'>
        <Select
          label='Hostname routing'
          size='xs'
          w={160}
          data={routingOptions}
          value={value}
          allowDeselect={false}
          onChange={(v) =>
            v &&
            v !== value &&
            action.run(async () => {
              await api.put(`/servers/${server}/routing`, { routing: v === 'auto' ? null : v });
              onChange();
            }, 'Saved.')
          }
        />
        <Group gap='xs'>
          <RoutingBadge routing={d.routing} />
          <Text size='xs' c='dimmed'>
            {d.source === 'detected' ? `detected: ${d.reason}` : d.reason}
          </Text>
        </Group>
      </Group>
      {d.routing === 'exclude' && info.hostnames > 0 && (
        <Alert color='orange'>
          {d.source === 'detected'
            ? `This server is detected as not Minecraft Java but has ${info.hostnames} hostname(s), which keep routing. Set routing to "Route" if that is right, or "Exclude" to stop them.`
            : `This server is excluded, so its ${info.hostnames} hostname(s) do not route; their DNS records are kept. Remove them if they are no longer needed.`}
        </Alert>
      )}
    </Section>
  );
}
