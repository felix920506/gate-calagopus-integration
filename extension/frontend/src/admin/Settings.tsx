import { Button, Group, NumberInput, PasswordInput, Stack, Switch, Text, TextInput } from '@mantine/core';
import { useEffect, useState } from 'react';
import { api, type Json } from '../api.ts';
import LanClient from '../LanClient.tsx';
import { LoadError, Section, useAction, useLoad } from '../ui.tsx';

export default function Settings() {
  const loaded = useLoad<Json>(() => api.get('/settings'));
  const action = useAction();
  const [general, setGeneral] = useState<Json | null>(null);
  const [token, setToken] = useState('');

  useEffect(() => {
    if (loaded.data) setGeneral(loaded.data.general);
  }, [loaded.data]);

  if (!general) return <LoadError error={loaded.error} />;
  const r = general.render;
  const setRender = (k: string, v: unknown) => setGeneral({ ...general, render: { ...r, [k]: v } });

  return (
    <Stack>
      {action.feedback}
      <Section title='Cloudflare'>
        <PasswordInput
          label='API token'
          description='Needs Zone → DNS: Edit and Zone → Zone: Read on the zones you configure.'
          placeholder={loaded.data?.has_cloudflare_api_token ? 'set (leave empty to keep)' : 'not set'}
          value={token}
          onChange={(e) => setToken(e.currentTarget.value)}
        />
        <TextInput
          label='API base URL'
          description='Changing it requires entering the token again.'
          value={general.cloudflare_api_base}
          onChange={(e) => setGeneral({ ...general, cloudflare_api_base: e.currentTarget.value })}
        />
        <TextInput
          label='Installation id'
          description={
            'Tags the DNS records this panel owns (comment "calagopus-gate:<id>:…"). Records with another id are never ' +
            'modified, so a staging panel can share a zone with production. Set in the gate_meta table.'
          }
          value={loaded.data?.instance_id ?? ''}
          readOnly
        />
      </Section>
      <LanClient />
      <Section title='Hostnames and sync'>
        <NumberInput
          label='Minutes a new server waits for an admin before a hostname is generated'
          description='0 waits for an admin forever.'
          min={0}
          value={general.hostname_grace_minutes}
          onChange={(v) => setGeneral({ ...general, hostname_grace_minutes: Number(v) || 0 })}
        />
        <NumberInput
          label='Seconds between background passes'
          min={5}
          max={3600}
          value={general.sync_interval_secs}
          onChange={(v) => setGeneral({ ...general, sync_interval_secs: Number(v) || 30 })}
        />
        <NumberInput
          label='Removal limit'
          description='Most routes a gateway, or DNS records a zone, may lose in one background pass. Larger removals wait for confirmation on the Overview tab.'
          min={0}
          value={general.removal_limit}
          onChange={(v) => setGeneral({ ...general, removal_limit: Math.max(0, Number(v) || 0) })}
        />
        <Switch
          label="Write applied routes to the gateways' config files"
          description="Gateways reached through Gate's API (the older kit) only. gate-agent always edits the config file."
          checked={general.persist}
          onChange={(e) => setGeneral({ ...general, persist: e.currentTarget.checked })}
        />
        <TextInput
          label='Reserved names'
          description='Comma-separated labels or hostnames that cannot be assigned.'
          value={(r.reserved_names ?? []).join(', ')}
          onChange={(e) =>
            setRender(
              'reserved_names',
              e.currentTarget.value
                .split(',')
                .map((s) => s.trim())
                .filter(Boolean),
            )
          }
        />
      </Section>
      <Section title='Messages'>
        <Text size='sm' c='dimmed'>
          Shown in the server list. {'{server}'} and {'{hostname}'} are replaced.
        </Text>
        {['offline_motd', 'suspended_motd', 'installing_motd'].map((k) => (
          <TextInput key={k} label={k.replace(/_/g, ' ')} value={r[k] ?? ''} onChange={(e) => setRender(k, e.currentTarget.value)} />
        ))}
      </Section>
      <Group>
        <Button
          loading={action.busy}
          onClick={() =>
            action.run(async () => {
              await api.put('/settings', { general, cloudflare_api_token: token === '' ? undefined : token });
              setToken('');
              loaded.reload();
            }, 'Settings saved.')
          }
        >
          Save settings
        </Button>
      </Group>
    </Stack>
  );
}
