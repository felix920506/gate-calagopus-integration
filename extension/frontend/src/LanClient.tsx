import { Badge, Button, Code, Group, Stack, Text } from '@mantine/core';
import { api, type Json } from './api.ts';
import { LoadError, Section, useAction, useLoad } from './ui.tsx';

// The panel's TLS client certificate for LAN control channels (STUDY D17).
// Gateways trust it with `lan-tls.sh trust-panel`; rotating it is staged so
// no gateway is cut off: create the next one, trust it everywhere, promote.

function download(name: string, pem: string) {
  const a = document.createElement('a');
  a.href = URL.createObjectURL(new Blob([pem], { type: 'application/x-pem-file' }));
  a.download = name;
  a.click();
  URL.revokeObjectURL(a.href);
}

function Cert({ label, cert, file }: { label: string; cert: Json; file: string }) {
  return (
    <Stack gap={4}>
      <Group gap='xs'>
        <Badge variant='light'>{label}</Badge>
        <Code>{cert.fingerprint}</Code>
      </Group>
      <Group gap='xs'>
        <Button size='xs' variant='light' onClick={() => download(file, cert.pem)}>
          Download {file}
        </Button>
        <Button size='xs' variant='subtle' onClick={() => navigator.clipboard?.writeText(cert.pem)}>
          Copy PEM
        </Button>
      </Group>
    </Stack>
  );
}

export default function LanClient() {
  const lan = useLoad<Json>(() => api.get('/lan'));
  const action = useAction();
  const run = (fn: () => Promise<Json>, ok: string) =>
    action.run(async () => {
      await fn();
      lan.reload();
    }, ok);
  const d = lan.data;

  return (
    <Section title='LAN client certificate'>
      <Text size='sm'>
        Gateways reached over a private LAN with self-signed TLS accept the panel only with this certificate. On each such
        gateway run <Code>lan-tls.sh trust-panel panel-client.pem</Code>. Only the public certificate is shown; its key
        stays in the panel.
      </Text>
      {action.feedback}
      <LoadError error={lan.error} />
      {d?.current && <Cert label='presented' cert={d.current} file='panel-client.pem' />}
      {d?.next ? (
        <>
          <Cert label='next' cert={d.next} file='panel-client-next.pem' />
          <Text size='xs' c='dimmed'>
            Trust the next certificate on every LAN gateway, then switch. Gateways that do not trust it yet will refuse the
            panel after the switch.
          </Text>
          <Group>
            <Button
              size='xs'
              loading={action.busy}
              onClick={() =>
                window.confirm('Switch to the next certificate? Every LAN gateway must already trust it.') &&
                run(() => api.post('/lan/promote'), 'The panel now presents the new certificate.')
              }
            >
              Switch to the next certificate
            </Button>
            <Button size='xs' variant='subtle' color='red' loading={action.busy} onClick={() => run(() => api.del('/lan/next'), 'Discarded.')}>
              Discard it
            </Button>
          </Group>
        </>
      ) : (
        <Group>
          <Button size='xs' variant='light' loading={action.busy} onClick={() => run(() => api.post('/lan/next'), 'Created; trust it on the gateways, then switch.')}>
            Rotate: create the next certificate
          </Button>
        </Group>
      )}
    </Section>
  );
}
