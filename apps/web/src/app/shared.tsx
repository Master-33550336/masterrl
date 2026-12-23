// Shared pieces of the app's pages: errors, the project gate, record links and form fields.
import { useInfiniteQuery, useMutation, useQueryClient } from '@tanstack/react-query';
import { useParams } from '@tanstack/react-router';
import { useState, type ReactNode } from 'react';
import { Button, Dialog, EmptyState, PlainError } from '@mrl/ui';
import { describeError, ProblemError } from '@mrl/api-client';
import { useCurrentScope } from './scopes';
import { mrl } from './session';

export function formValue(data: FormData, key: string) {
  const v = data.get(key);
  return typeof v === 'string' ? v.trim() : '';
}
export function useRegistryId() {
  return useParams({ strict: false, select: (params) => params.id ?? '' });
}
export function retryableRequest(error: unknown): boolean {
  return error instanceof ProblemError
    ? error.status >= 500 || error.status === 429
    : error instanceof TypeError;
}

export function Failure({ error }: { error: unknown }) {
  if (!error) return null;
  const info = describeError(error);
  return (
    <>
      <PlainError
        {...info}
        detail={info.detail ?? (error instanceof Error ? error.message : undefined)}
      />
      {error instanceof ProblemError &&
        error.problem.errors?.map((e) => (
          <p key={e.path + e.code}>
            {e.message} {e.hint}
          </p>
        ))}
    </>
  );
}
/** Renders `children` with the current project; with none, offers to create one. */
export function Project({ children }: { children: (id: string) => ReactNode }) {
  const { current, query } = useCurrentScope();
  if (current.project) return children(current.project.id);
  if (query.isPending) return <p role="status">Finding your project…</p>;
  if (query.isError) return <Failure error={query.error} />;
  return (
    <EmptyState
      icon="grid"
      title="No project yet"
      description={
        current.workspace
          ? 'A project keeps your models, data and training runs together. Create one to start.'
          : 'Ask an admin to add you to a workspace, then create a project there.'
      }
      action={current.workspace && <NewProjectButton />}
    />
  );
}

/** A slug for the address from a display name: `My chat bot` → `my-chat-bot`. */
export function projectSlug(name: string) {
  const slug = name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+/, '')
    .slice(0, 63)
    .replace(/-+$/, '');
  return slug || 'project';
}

/** "New project" button and dialog for the current workspace (`POST /workspaces/{ws}/projects`). */
export function NewProjectButton({
  variant = 'primary',
  size,
}: {
  variant?: 'primary' | 'secondary';
  size?: 'sm' | 'md';
}) {
  const { current, choose } = useCurrentScope();
  const client = useQueryClient();
  const [open, setOpen] = useState(false);
  const workspace = current.workspace?.id;
  const create = useMutation({
    mutationFn: (name: string) =>
      mrl().POST('/api/v1/workspaces/{ws}/projects', {
        path: { ws: workspace ?? '' },
        body: { name, slug: projectSlug(name) },
      }),
    onSuccess: async (project) => {
      await client.invalidateQueries({ queryKey: ['scopes'] });
      choose('project', project.id);
      setOpen(false);
    },
  });
  if (!workspace) return null;
  return (
    <>
      <Button
        variant={variant}
        size={size}
        onClick={() => {
          create.reset();
          setOpen(true);
        }}
      >
        New project
      </Button>
      <Dialog
        open={open}
        onClose={() => {
          setOpen(false);
        }}
        title="New project"
      >
        <form
          className="mt-3 grid gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            create.mutate(formValue(new FormData(e.currentTarget), 'name'));
          }}
        >
          <Field label="Project name" name="name" />
          <Failure error={create.error} />
          <div className="flex gap-2">
            <Button type="submit" variant="primary" disabled={create.isPending}>
              {create.isPending ? 'Creating…' : 'Create project'}
            </Button>
            <Button
              type="button"
              variant="secondary"
              onClick={() => {
                setOpen(false);
              }}
            >
              Cancel
            </Button>
          </div>
        </form>
      </Dialog>
    </>
  );
}
export function usePages<T extends { items: unknown[]; next_cursor?: string | null }>(
  key: string[],
  load: (cursor?: string) => Promise<T>,
) {
  return useInfiniteQuery({
    queryKey: key,
    staleTime: 0,
    initialPageParam: undefined as string | undefined,
    queryFn: ({ pageParam }) => load(pageParam),
    getNextPageParam: (page) => page.next_cursor ?? undefined,
  });
}
export const linkClass = 'font-medium text-accent underline underline-offset-4';
export function recordHref(section: string, id: string) {
  return '#/' + section + '/' + encodeURIComponent(id);
}
export function Field({
  label,
  name,
  required = true,
  initial,
}: {
  label: string;
  name: string;
  required?: boolean;
  initial?: string;
}) {
  return (
    <label className="grid gap-1 text-sm font-medium">
      {label}
      <input
        key={name}
        className="rounded-md border border-border bg-bg px-3 py-2 text-fg"
        name={name}
        required={required}
        defaultValue={initial}
      />
    </label>
  );
}
export const panel = 'grid gap-4 rounded-lg border border-border bg-surface p-5';
