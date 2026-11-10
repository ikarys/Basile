import Markdown from "react-markdown";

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
  const linked = text.replace(/\[E-(\d+)\]/g, (_, raw: string) => {
    const id = Number(raw);
    const n = sourceNumber(id);
    return unsupported.includes(id) || n === undefined
      ? `⚠E-${id}`
      : `[${n}](#E-${id})`;
  });

  return (
    <div className="space-y-3 text-sm leading-relaxed [&_code]:rounded [&_code]:bg-deck-2 [&_code]:px-1 [&_ol]:list-decimal [&_ol]:pl-5 [&_pre]:overflow-x-auto [&_pre]:rounded [&_pre]:bg-deck-2 [&_pre]:p-3 [&_ul]:list-disc [&_ul]:pl-5">
      <Markdown
        skipHtml
        disallowedElements={["img"]}
        components={{
          a: ({ href, children }) => {
            if (href?.startsWith("#E-")) {
              const id = Number(href.slice(3));
              return (
                <button
                  type="button"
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
