import { Tabs } from '@mantine/core';
import { useState } from 'react';
import ServerTypes from './ServerTypes.tsx';
import Overview from './admin/Overview.tsx';
import Hostnames from './admin/Hostnames.tsx';
import Gateways from './admin/Gateways.tsx';
import Topology from './admin/Topology.tsx';
import Import from './admin/Import.tsx';
import Settings from './admin/Settings.tsx';

export default function AdminPage() {
  const [tab, setTab] = useState<string | null>('overview');
  return (
    <Tabs value={tab} onChange={setTab} keepMounted={false}>
      <Tabs.List mb='md'>
        <Tabs.Tab value='overview'>Overview</Tabs.Tab>
        <Tabs.Tab value='hostnames'>Hostnames</Tabs.Tab>
        <Tabs.Tab value='types'>Server types</Tabs.Tab>
        <Tabs.Tab value='gateways'>Gateways</Tabs.Tab>
        <Tabs.Tab value='topology'>Topology</Tabs.Tab>
        <Tabs.Tab value='import'>Import</Tabs.Tab>
        <Tabs.Tab value='settings'>Settings</Tabs.Tab>
      </Tabs.List>
      <Tabs.Panel value='overview'>
        <Overview goTo={setTab} />
      </Tabs.Panel>
      <Tabs.Panel value='hostnames'>
        <Hostnames />
      </Tabs.Panel>
      <Tabs.Panel value='types'>
        <ServerTypes />
      </Tabs.Panel>
      <Tabs.Panel value='gateways'>
        <Gateways />
      </Tabs.Panel>
      <Tabs.Panel value='topology'>
        <Topology />
      </Tabs.Panel>
      <Tabs.Panel value='import'>
        <Import />
      </Tabs.Panel>
      <Tabs.Panel value='settings'>
        <Settings />
      </Tabs.Panel>
    </Tabs>
  );
}
