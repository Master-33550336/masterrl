import { useQuery } from '@tanstack/react-query';
import { mrl } from '../../app/session';
import { Failure, linkClass } from '../../app/shared';

/** Home card: alerts that still need a look (Doc 10 §4.1). */
export default function AlertsHomeCard() {
  const open = useQuery({
    queryKey: ['home alerts'],
    queryFn: () => mrl().GET('/api/v1/alerts', { query: { state: 'OPEN', limit: '50' } }),
  });
  const items = open.data?.items ?? [];
  return (
    <section aria-labelledby="home-alerts" className="rounded-md border border-border p-4">
      <h3 id="home-alerts" className="font-semibold">
        Alerts
      </h3>
      <Failure error={open.error} />
      {open.isSuccess && (
        <>
          <p className="text-2xl font-semibold">
            {items.length}
            {open.data.next_cursor ? '+' : ''}
          </p>
          <p className="text-sm text-fg-muted">open</p>
          <ul className="mt-2 grid gap-1">
            {items.slice(0, 3).map((a) => (
              <li key={a.id}>{a.title}</li>
            ))}
          </ul>
        </>
      )}
      <a className={linkClass} href="#/alerts">
        All alerts
      </a>
    </section>
  );
}
