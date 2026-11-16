import { useI18n } from "./i18n";

const BUTTON = "rounded-md px-2 py-1 text-[13px] text-drift hover:text-fog disabled:opacity-50";

/** Clamps `page` to the last page, so a list that shrank under the reader never shows empty. */
export function pageOf(page: number, total: number, size: number): number {
  return Math.min(page, Math.max(0, Math.ceil(total / size) - 1));
}

/** Previous / range / next controls for a list already sliced by the caller; hidden on one page. */
export function Pager({
  page,
  size,
  total,
  onPage,
}: {
  page: number;
  size: number;
  total: number;
  onPage: (page: number) => void;
}) {
  const { t } = useI18n();
  const last = Math.ceil(total / size) - 1;
  if (last < 1) return null;
  return (
    <nav
      aria-label={t.common.pages}
      className="mt-4 flex items-center justify-end gap-3 text-[13px] text-drift"
    >
      <button type="button" onClick={() => onPage(page - 1)} disabled={page === 0} className={BUTTON}>
        {t.common.previous}
      </button>
      <span>{t.common.range(page * size + 1, Math.min((page + 1) * size, total), total)}</span>
      <button type="button" onClick={() => onPage(page + 1)} disabled={page >= last} className={BUTTON}>
        {t.common.next}
      </button>
    </nav>
  );
}
