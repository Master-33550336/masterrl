import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { useState } from 'react';
import { z } from 'zod';
import { describeError } from '@mrl/api-client';
import { Button } from '@mrl/ui';
import { mrl } from '../../../app/session';
import { useCurrentScope } from '../../../app/scopes';

const envelope = z.strictObject({ bundle: z.string(), digest: z.string(), signature: z.string() });
const status: Record<string, string> = {
  PENDING_APPROVAL: 'Waiting for approval',
  PROBING: 'Waiting for a machine to pass its check',
  ENABLED: 'Ready on checked machines',
  DISABLED: 'Turned off',
  REVOKED: 'Turned off',
};

type Change = File | { ev: string; approve: boolean };

async function change(input: Change) {
  if (input instanceof File) {
    if (input.size > 1024 * 1024) throw new Error('Choose a file up to 1 MB.');
    const parsed = envelope.safeParse(JSON.parse(await input.text()));
    if (!parsed.success)
      throw new Error('Choose a signed file with a bundle, digest and signature.');
    return mrl().POST('/api/v1/engines', { body: parsed.data });
  }
  const path = { ev: input.ev };
  return input.approve
    ? mrl().POST('/api/v1/engine-versions/{ev}:approve', { path })
    : mrl().POST('/api/v1/engine-versions/{ev}:disable', { path });
}

/** Signed third-party adapters are the `ext-` engines; first-party ones are built in. */
async function listInstalls() {
  const { items } = await mrl().GET('/api/v1/engines');
  return items
    .filter(({ name }) => name.startsWith('ext-'))
    .flatMap(({ name, versions }) =>
      versions.map(({ version, status }) => ({ ev: `${name}@${version}`, name, version, status })),
    );
}

/** Signed platform adapters require a separate decision before any machine is contacted. */
export default function Install() {
  const { current } = useCurrentScope();
  const [file, setFile] = useState<File>();
  const client = useQueryClient();
  const installs = useQuery({
    queryKey: ['engine-installs', current],
    queryFn: listInstalls,
    enabled: false,
  });
  function refresh() {
    void installs.refetch();
    void client.invalidateQueries({ queryKey: ['engines'] });
    void client.invalidateQueries({ queryKey: ['capabilities'] });
  }
  const action = useMutation({ mutationFn: change, onSuccess: refresh });
  const error = action.error ?? installs.error;
  return (
    <div className="flex flex-col items-start gap-3">
      <p>
        Upload the publisher’s signed JSON file. Approval starts machine checks. This engine will be
        available to everyone on this server.
      </p>
      <label>
        Signed engine file{' '}
        <input
          type="file"
          accept=".json"
          onChange={(e) => {
            setFile(e.target.files?.[0]);
          }}
        />
      </label>
      <div className="flex flex-wrap gap-2">
        <Button
          disabled={!file || action.isPending}
          onClick={() => {
            if (file) action.mutate(file);
          }}
        >
          Check signature
        </Button>
        <Button disabled={installs.isFetching} onClick={refresh}>
          Refresh installations
        </Button>
      </div>
      {error && (
        <p role="alert">
          {error instanceof SyntaxError
            ? 'Choose a valid JSON file.'
            : (describeError(error).detail ?? error.message)}
        </p>
      )}
      <div role="status">
        {installs.isFetching
          ? 'Checking installations…'
          : installs.data?.length === 0 && 'No installations yet.'}
      </div>
      {installs.data?.map(({ ev, name, version, status: state }) => (
        <div className="flex flex-wrap items-center gap-2" key={ev}>
          <strong>
            {name} {version}
          </strong>
          <span>{status[state]}</span>
          {state === 'PENDING_APPROVAL' && (
            <Button
              disabled={action.isPending}
              onClick={() => {
                action.mutate({ ev, approve: true });
              }}
            >
              Approve {name} {version}
            </Button>
          )}
          {state !== 'DISABLED' && state !== 'REVOKED' && (
            <Button
              disabled={action.isPending}
              onClick={() => {
                action.mutate({ ev, approve: false });
              }}
            >
              Turn off {name} {version} permanently
            </Button>
          )}
        </div>
      ))}
    </div>
  );
}
