import { Fragment } from "react";

/** Renders simple assistant prose safely: paragraphs, bullet lists, and **bold** emphasis. */
export function RichText({ text }: { text: string }) {
  const lines = text.split("\n");
  const blocks: { kind: "p" | "ul"; items: string[] }[] = [];

  for (const rawLine of lines) {
    const line = rawLine.trim();
    if (!line) continue;
    const isBullet = /^[-•*]\s+/.test(line);
    if (isBullet) {
      const clean = line.replace(/^[-•*]\s+/, "");
      const prev = blocks[blocks.length - 1];
      if (prev && prev.kind === "ul") {
        prev.items.push(clean);
      } else {
        blocks.push({ kind: "ul", items: [clean] });
      }
    } else {
      blocks.push({ kind: "p", items: [line] });
    }
  }

  const renderInline = (str: string) => {
    const parts = str.split(/(\*\*[^*]+\*\*)/g);
    return parts.map((part, i) => {
      if (part.startsWith("**") && part.endsWith("**") && part.length > 4) {
        return <strong key={i}>{part.slice(2, -2)}</strong>;
      }
      return <Fragment key={i}>{part}</Fragment>;
    });
  };

  return (
    <div className="rich-text">
      {blocks.map((blk, i) =>
        blk.kind === "ul" ? (
          <ul key={i}>
            {blk.items.map((item, j) => (
              <li key={j}>{renderInline(item)}</li>
            ))}
          </ul>
        ) : (
          <p key={i}>{renderInline(blk.items[0])}</p>
        )
      )}
    </div>
  );
}
