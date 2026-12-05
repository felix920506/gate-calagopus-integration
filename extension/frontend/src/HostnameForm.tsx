import { Button, Group, NumberInput, Select, Text, TextInput } from '@mantine/core';
import { useState } from 'react';
import { api, type Json } from './api.ts';
import type { useAction } from './ui.tsx';

type Action = ReturnType<typeof useAction>;

// Hostname, edge target and pinned allocation for one server, and the Assign
// button. Shared by the admin page's Hostnames tab and a server's admin page.
export function AssignFields({
  server,
  allocations,
  targets,
  disabled,
  action,
  onAssigned,
}: {
  server: string | null;
  allocations: Json[];
  targets: Json[];
  disabled: boolean;
  action: Action;
  onAssigned: () => void;
}) {
  const [hostname, setHostname] = useState('');
  const [target, setTarget] = useState<string | null>(null);
  const [allocation, setAllocation] = useState<string | null>(null);
  return (
    <>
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
        data={allocations.map((a: Json) => ({
          value: a.uuid,
          label: `${a.ip}:${a.port}${a.primary ? ' (primary)' : ''}`,
        }))}
        value={allocation}
        onChange={setAllocation}
      />
      <Button
        loading={action.busy}
        disabled={!server || !hostname || disabled}
        onClick={() =>
          action
            .run(
              () => api.post('/hostnames', { server, hostname, target_uuid: target, allocation_uuid: allocation }),
              `Assigned ${hostname}. DNS follows once every ingress gateway carries it.`,
            )
            .then((ok) => {
              if (ok) {
                setHostname('');
                onAssigned();
              }
            })
        }
      >
        Assign
      </Button>
    </>
  );
}

// "n of m hostname(s) used" and the per-server limit, saved on blur.
export function HostnameLimit({ server, action, onSaved }: { server: Json; action: Action; onSaved: () => void }) {
  return (
    <Group align='end'>
      <Text size='sm'>
        {server.hostnames} of {server.hostname_limit} hostname(s) used.
      </Text>
      <NumberInput
        size='xs'
        w={140}
        min={0}
        max={64}
        label='Hostname limit'
        defaultValue={server.hostname_limit}
        key={`${server.uuid}-${server.hostname_limit}`}
        onBlur={(e) => {
          const limit = Number(e.currentTarget.value);
          if (limit !== server.hostname_limit)
            action.run(async () => {
              await api.put(`/servers/${server.uuid}/limit`, { limit });
              onSaved();
            }, 'Limit saved.');
        }}
      />
    </Group>
  );
}
