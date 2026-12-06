import { Alert, Badge, Button, Code, Group, Stack, Table, Text } from '@mantine/core';
import { useState } from 'react';
import { api, type Json } from '../api.ts';
import { LoadError, Section, useAction, useLoad, when } from '../ui.tsx';

export default function Overview({ goTo }: { goTo: (tab: string) => void }) {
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
                  {(report?.gateways?.[g.name]?.warnings ?? []).map((w: string) => (
                    <Text key={w} c='orange' size='xs'>
                      {w}
                    </Text>
                  ))}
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
