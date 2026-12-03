import { Alert, Badge, Group, Paper, Stack, Table, Text } from '@mantine/core';
import { useEffect, useState } from 'react';
import { httpErrorToHuman } from '@/api/axios.ts';
import ServerContentContainer from '@/elements/containers/ServerContentContainer.tsx';
import { useServerStore } from '@/stores/server.ts';
import { type Json, serverHostnames } from './api.ts';

// Read-only: hostnames involve DNS, so only admins create or change them.
export default function ServerHostnames() {
  const uuid = useServerStore((s) => s.server.uuid);
  const [data, setData] = useState<Json | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    serverHostnames(uuid)
      .then(setData)
      .catch((e) => setError(httpErrorToHuman(e)));
  }, [uuid]);

  return (
    <ServerContentContainer title='Hostnames'>
      <Stack>
        {error && <Alert color='red'>{error}</Alert>}
        {data && !data.routed && data.hostnames.length === 0 && (
          <Alert color='gray'>
            This server is not reached through a hostname. Players connect with the address and port on the Network
            page.
          </Alert>
        )}
        {data?.pending && (
          <Alert color='blue'>An admin has not assigned a hostname to this server yet.</Alert>
        )}
        {data && (data.routed || data.hostnames.length > 0) && (
          <Paper withBorder p='md'>
            {data.hostnames.length === 0 ? (
              <Text size='sm'>This server has no hostname.</Text>
            ) : (
              <Table>
                <Table.Thead>
                  <Table.Tr>
                    <Table.Th>Address</Table.Th>
                    <Table.Th>Status</Table.Th>
                  </Table.Tr>
                </Table.Thead>
                <Table.Tbody>
                  {data.hostnames.map((h: Json) => (
                    <Table.Tr key={h.hostname}>
                      <Table.Td>
                        <Text ff='monospace'>{h.hostname}</Text>
                      </Table.Td>
                      <Table.Td>
                        <Group gap='xs'>
                          <Badge color={h.live ? 'green' : 'yellow'}>{h.live ? 'routed' : 'being set up'}</Badge>
                          {h.dns_state === 'conflict' || h.dns_state === 'error' ? (
                            <Badge color='red'>DNS problem, contact an admin</Badge>
                          ) : null}
                        </Group>
                      </Table.Td>
                    </Table.Tr>
                  ))}
                </Table.Tbody>
              </Table>
            )}
            <Text size='xs' c='dimmed' mt='sm'>
              Players join with the address above, without a port. Contact an admin to change it.
            </Text>
          </Paper>
        )}
      </Stack>
    </ServerContentContainer>
  );
}
