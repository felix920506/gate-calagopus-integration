import { Alert, Group, Paper, Stack, Title } from '@mantine/core';
import { type ReactNode, useCallback, useEffect, useState } from 'react';
import { httpErrorToHuman } from '@/api/axios.ts';

// ---- shared bits -----------------------------------------------------------

export function useLoad<T>(load: () => Promise<T>, deps: unknown[] = []) {
  const [data, setData] = useState<T | null>(null);
  const [error, setError] = useState<string | null>(null);
  const reload = useCallback(() => {
    load()
      .then((d) => {
        setData(d);
        setError(null);
      })
      .catch((e) => setError(httpErrorToHuman(e)));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, deps);
  useEffect(() => reload(), [reload]);
  return { data, error, reload };
}

export function useAction() {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [message, setMessage] = useState<string | null>(null);
  const run = async (fn: () => Promise<unknown>, ok?: string) => {
    setBusy(true);
    setError(null);
    setMessage(null);
    try {
      await fn();
      if (ok) setMessage(ok);
      return true;
    } catch (e) {
      setError(httpErrorToHuman(e));
      return false;
    } finally {
      setBusy(false);
    }
  };
  const feedback = (
    <>
      {error && (
        <Alert color='red' withCloseButton onClose={() => setError(null)}>
          {error}
        </Alert>
      )}
      {message && (
        <Alert color='green' withCloseButton onClose={() => setMessage(null)}>
          {message}
        </Alert>
      )}
    </>
  );
  return { busy, run, feedback };
}

export function Section({ title, children, right }: { title: string; children: ReactNode; right?: ReactNode }) {
  return (
    <Paper withBorder p='md'>
      <Stack gap='sm'>
        <Group justify='space-between'>
          <Title order={4}>{title}</Title>
          {right}
        </Group>
        {children}
      </Stack>
    </Paper>
  );
}

export const stateColor: Record<string, string> = {
  synced: 'green',
  pending: 'yellow',
  conflict: 'red',
  error: 'red',
  external: 'gray',
};

export function when(ts?: string | null) {
  return ts ? new Date(ts).toLocaleString() : '-';
}

export function LoadError({ error }: { error: string | null }) {
  return error ? <Alert color='red'>{error}</Alert> : null;
}

