import Markdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { useI18n } from "./i18n";

export function Answer({
  text,
  sourceNumber,
  unsupported,
  onCite,
}: {
  text: string;
  sourceNumber: (evidenceId: number) => number | undefined;
  unsupported: number[];
  onCite: (evidenceId: number) => void;
}) {
  const { t: i18n } = useI18n();
  const linked = text.replace(/\[E-(\d+)\]/g, (_, raw: string) => {
    const id = Number(raw);
    const n = sourceNumber(id);
    return unsupported.includes(id) || n === undefined
      ? `[⚠E-${id}](#unsupported-E-${id})`
      : `[${n}](#E-${id})`;
  });

  return (
    <div className="space-y-3 text-sm leading-relaxed [&_code]:rounded [&_code]:bg-deck-2 [&_code]:px-1 [&_ol]:list-decimal [&_ol]:pl-5 [&_pre]:overflow-x-auto [&_pre]:rounded [&_pre]:bg-deck-2 [&_pre]:p-3 [&_table]:block [&_table]:overflow-x-auto [&_td]:border [&_td]:border-rule [&_td]:px-2 [&_td]:py-1 [&_th]:border [&_th]:border-rule [&_th]:px-2 [&_th]:py-1 [&_th]:text-left [&_ul]:list-disc [&_ul]:pl-5">
      <Markdown
        remarkPlugins={[remarkGfm]}
        skipHtml
        disallowedElements={["img"]}
        components={{
          a: ({ href, children }) => {
            if (href?.startsWith("#unsupported-")) {
              return (
                <span
                  title={i18n.answer.unsupported}
                  aria-label={i18n.answer.unsupported}
                  className="mx-0.5 text-xs font-semibold text-down"
                >
                  {children}
                </span>
              );
            }
            if (href?.startsWith("#E-")) {
              const match = /^#E-(\d+)$/.exec(href);
              if (!match) return <span>{children}</span>;
              const id = Number(match[1]);
              const label = String(children);
              return (
                <button
                  type="button"
                  aria-label={/^\d+$/.test(label) ? i18n.answer.source(Number(label)) : undefined}
                  onClick={() => onCite(id)}
                  className="mx-0.5 rounded bg-signal/15 px-1 text-xs font-semibold text-signal hover:bg-signal/25"
                >
                  {children}
                </button>
              );
            }
            return (
              <a
                href={href}
                target="_blank"
                rel="noopener noreferrer"
                className="text-signal underline"
              >
                {children}
              </a>
            );
          },
        }}
      >
        {linked}
      </Markdown>
    </div>
  );
}
