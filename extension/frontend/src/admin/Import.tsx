import { Alert, Button, Checkbox, Group, Stack, Table, Text } from '@mantine/core';
import { useState } from 'react';
import { api, type Json } from '../api.ts';
import { Section, useAction } from '../ui.tsx';

export default function Import() {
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
