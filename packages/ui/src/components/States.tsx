import { useEffect, useId, useState, type ReactNode } from 'react';
import { cn } from '../lib/cn';
import {
  countUnknownError,
  currentPlatform,
  guidanceFor,
  unknownErrorCounts,
  useGuidance,
} from '../hooks/useGuidance';
import { Button } from './Button';
import { Icon, type IconName } from './Icon';

export interface PlainErrorProps {
  /** Catalog code, e.g. `MRL-CAP-012`. Unknown or missing codes show the generic explanation. */
  code?: string;
  /** Extra detail from the server, shown under the explanation. */
  detail?: string;
  /** Support reference; shown so people can quote it. */
  traceId?: string;
  onRetry?: () => void;
  className?: string;
  /** Heading level for the title inside a page. */
  headingLevel?: 2 | 3;
  /** Shown under the explanation, e.g. the list of problems. */
  children?: ReactNode;
  /** Extra lines for "Copy diagnostics", e.g. each problem with its code. */
  diagnostics?: string[];
}

/** The text "Copy diagnostics" puts on the clipboard. Stays on this computer until pasted. */
export function diagnosticsText({
  code,
  detail,
  traceId,
  diagnostics = [],
}: Pick<PlainErrorProps, 'code' | 'detail' | 'traceId' | 'diagnostics'>) {
  const unknown = Object.entries(unknownErrorCounts());
  return [
    'MasterRL diagnostics',
    `Time: ${new Date().toISOString()}`,
    code && `Error code: ${code}`,
    traceId && `Reference: ${traceId}`,
    detail && `Detail: ${detail}`,
    ...diagnostics,
    typeof location === 'undefined' ? undefined : `Page: ${location.hash || location.pathname}`,
    typeof navigator === 'undefined' ? undefined : `Browser: ${navigator.userAgent}`,
    unknown.length > 0 &&
      `Codes with no explanation yet: ${unknown.map(([c, n]) => `${c} ×${n}`).join(', ')}`,
  ]
    .filter(Boolean)
    .join('\n');
}

/** What happened, why, and what to do — from the guidance catalog. Used by every error state. */
export function PlainError({
  code,
  detail,
  traceId,
  onRetry,
  className,
  headingLevel = 2,
  children,
  diagnostics,
}: PlainErrorProps) {
  const guidance = useGuidance(code);
  const titleId = useId();
  const [copied, setCopied] = useState<'yes' | 'no'>();
  // Count codes the catalog can't explain yet, on this computer only (Doc 25 §4, Doc 22 §14).
  useEffect(() => {
    if (!guidance.known) countUnknownError(code);
  }, [guidance.known, code]);
  const Heading = headingLevel === 2 ? 'h2' : 'h3';
  const platform = currentPlatform();
  const steps = [
    ...guidance.what_to_do.steps,
    ...((platform && guidance.what_to_do[platform]) ?? []),
  ];

  return (
    <section
      role="alert"
      aria-labelledby={titleId}
      className={cn('rounded-md border border-danger bg-bg p-4 text-fg', className)}
    >
      <Heading id={titleId} className="flex items-center gap-2 font-semibold text-danger">
        <Icon name="alert" />
        {guidance.title}
      </Heading>
      <p className="mt-2">
        <span className="font-medium">Why: </span>
        {guidance.why}
      </p>
      {detail && <p className="mt-1 text-fg-muted">{detail}</p>}
      {children}
      {steps.length > 0 && (
        <div className="mt-2">
          <p className="font-medium">What to do:</p>
          <ol className="ml-5 list-decimal">
            {steps.map((step) => (
              <li key={step}>{step}</li>
            ))}
          </ol>
        </div>
      )}
      <div className="mt-3 flex flex-wrap items-center gap-3 text-sm text-fg-muted">
        {code && (
          <span>
            Error code:{' '}
            {guidance.docs_link ? (
              <a className="text-accent underline" href={guidance.docs_link}>
                {code}
              </a>
            ) : (
              <code>{code}</code>
            )}
          </span>
        )}
        {traceId && (
          <span>
            Reference: <code>{traceId}</code>
          </span>
        )}
        {onRetry && (
          <Button size="sm" onClick={onRetry}>
            Try again
          </Button>
        )}
      </div>
      <details className="mt-2 text-sm">
        <summary className="cursor-pointer text-fg-muted">Details</summary>
        <div className="mt-2 flex flex-wrap items-center gap-3">
          <Button
            size="sm"
            onClick={() => {
              const text = diagnosticsText({ code, detail, traceId, diagnostics });
              navigator.clipboard.writeText(text).then(
                () => {
                  setCopied('yes');
                },
                () => {
                  setCopied('no');
                },
              );
            }}
          >
            Copy diagnostics
          </Button>
          <span role="status">
            {copied === 'yes' && 'Copied. Paste it into your report.'}
            {copied === 'no' && 'Your browser blocked copying. Select the text below instead.'}
          </span>
        </div>
        {copied === 'no' && (
          <pre className="mt-2 whitespace-pre-wrap">
            {diagnosticsText({ code, detail, traceId, diagnostics })}
          </pre>
        )}
      </details>
    </section>
  );
}

/** A problem as the API reports it (job rejections, preflight issues, capability problems). */
export interface ReasonProblem {
  code?: string;
  message: string;
  hint?: string;
  path?: string | null;
}

/** A record's `state_reason` / `invalid_reason`: `{code, message, problems?}`. */
export interface Reason {
  code?: string;
  message?: string;
  problems?: ReasonProblem[];
}

const text = (x: unknown) => (typeof x === 'string' && x ? x : undefined);

function readReason(value: unknown): Reason {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return {};
  const v = value as Record<string, unknown>;
  const problems = Array.isArray(v.problems)
    ? v.problems.flatMap((p: unknown): ReasonProblem[] => {
        const q = (p && typeof p === 'object' ? p : {}) as Record<string, unknown>;
        const message = text(q.message);
        return message
          ? [{ message, code: text(q.code), hint: text(q.hint), path: text(q.path) }]
          : [];
      })
    : undefined;
  return { code: text(v.code), message: text(v.message) ?? text(v.detail), problems };
}

/**
 * The code to explain: the reason's own code if the catalog knows it, else the failure class
 * (`OOM/OOM_GPU`, then `OOM`), else whichever is set (shown with the generic explanation).
 */
export function reasonCode(reason: Reason, failureClass?: string | null): string | undefined {
  const tries = [reason.code, failureClass ?? undefined, failureClass?.split('/')[0]];
  return tries.find((c) => c && guidanceFor(c).known) ?? reason.code ?? failureClass ?? undefined;
}

export interface ReasonErrorProps {
  /** `state_reason`, `invalid_reason` or any `{code, message, problems}` object. */
  reason: unknown;
  /** The run's `failure_class`, used when the reason has no catalogued code. */
  failureClass?: string | null;
  headingLevel?: 2 | 3;
  className?: string;
}

/** Why a run, import or check stopped: the catalog entry, its code and each problem's hint. */
export function ReasonError({
  reason,
  failureClass,
  headingLevel = 3,
  className,
}: ReasonErrorProps) {
  const r = readReason(reason);
  if (!r.code && !r.message && !r.problems?.length && !failureClass) return null;
  const code = reasonCode(r, failureClass);
  const problems = r.problems ?? [];
  return (
    <PlainError
      code={code}
      detail={r.message}
      headingLevel={headingLevel}
      className={className}
      diagnostics={[
        ...(failureClass && failureClass !== code ? [`Failure class: ${failureClass}`] : []),
        ...problems.map((p) => [p.code, p.path, p.message, p.hint].filter(Boolean).join(' · ')),
      ]}
    >
      {problems.length > 0 && (
        <ul className="mt-2 ml-5 list-disc">
          {problems.map((p, i) => (
            <li key={i}>
              {p.message} {p.hint}{' '}
              {p.code && p.code !== code && (
                <code className="text-xs text-fg-muted">{p.code}</code>
              )}
            </li>
          ))}
        </ul>
      )}
    </PlainError>
  );
}

export interface EmptyStateProps {
  title: string;
  /** Say what to do next, e.g. "Upload a JSONL file or import one from Hugging Face." */
  description: string;
  icon?: IconName;
  action?: ReactNode;
  className?: string;
}

export function EmptyState({
  title,
  description,
  icon = 'info',
  action,
  className,
}: EmptyStateProps) {
  return (
    <div
      className={cn(
        'flex flex-col items-center gap-2 rounded-md border border-dashed border-border p-8 text-center',
        className,
      )}
    >
      <Icon name={icon} className="size-6 text-fg-muted" />
      <p className="font-semibold text-fg">{title}</p>
      <p className="max-w-prose text-fg-muted">{description}</p>
      {action && <div className="mt-2">{action}</div>}
    </div>
  );
}

export interface LoadingStateProps {
  /** Read out to screen readers, e.g. "Loading runs". */
  label: string;
  /** Number of skeleton lines. */
  lines?: number;
  className?: string;
}

/** Skeleton lines, never a bare spinner. */
export function LoadingState({ label, lines = 3, className }: LoadingStateProps) {
  return (
    <div role="status" aria-live="polite" className={cn('flex flex-col gap-2', className)}>
      <span className="sr-only">{label}</span>
      {Array.from({ length: lines }, (_, i) => (
        <div
          key={i}
          aria-hidden="true"
          className={cn(
            'h-4 animate-pulse rounded bg-surface motion-reduce:animate-none',
            i === lines - 1 ? 'w-2/3' : 'w-full',
          )}
        />
      ))}
    </div>
  );
}

export interface ErrorLike {
  code?: string;
  detail?: string;
  traceId?: string;
}

export interface AsyncViewProps<T> {
  /** What is loading, e.g. "runs" → "Loading runs". */
  noun: string;
  status: 'pending' | 'error' | 'success';
  data: T | undefined;
  error?: ErrorLike | null;
  isEmpty?: (data: T) => boolean;
  empty: Omit<EmptyStateProps, 'className'>;
  onRetry?: () => void;
  children: (data: T) => ReactNode;
}

/** One place that guarantees loading, empty and error states for an async view. */
export function AsyncView<T>({
  noun,
  status,
  data,
  error,
  isEmpty,
  empty,
  onRetry,
  children,
}: AsyncViewProps<T>) {
  if (status === 'pending') return <LoadingState label={`Loading ${noun}`} />;
  if (status === 'error' || data === undefined) {
    return (
      <PlainError
        code={error?.code}
        detail={error?.detail}
        traceId={error?.traceId}
        onRetry={onRetry}
      />
    );
  }
  if (isEmpty?.(data)) return <EmptyState {...empty} />;
  return <>{children(data)}</>;
}
