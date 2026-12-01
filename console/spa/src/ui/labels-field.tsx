import { useRef, useState, type ReactNode } from "react";
import { XIcon } from "lucide-react";
import { Badge } from "@/ui/shadcn/badge";
import { Button } from "@/ui/button";
import { TextField } from "@/ui/text-field";

export type Limits = { labels: number; key: number; value: number; tags: number; tag: number };

export function Chip({ children, remove, removeLabel }: { children: ReactNode; remove?: () => void; removeLabel?: string }) {
  return (
    <Badge
      variant="secondary"
      className="h-6 gap-xs rounded-s border border-line bg-sunken px-s font-mono text-small font-regular text-text"
    >
      <span className="max-w-[280px] truncate">{children}</span>
      {remove && (
        <button
          type="button"
          aria-label={removeLabel}
          title={removeLabel}
          onClick={remove}
          className="-mr-xs flex size-4 items-center justify-center rounded-s text-faint transition-colors duration-quick hover:bg-hover hover:text-text focus-visible:ring-[3px] focus-visible:ring-focus focus-visible:outline-none"
        >
          <XIcon className="size-3" />
        </button>
      )}
    </Badge>
  );
}

function Part({ title, count, most, children }: { title: string; count: number; most: number; children: ReactNode }) {
  return (
    <div className="flex flex-col gap-s">
      <div className="flex items-baseline justify-between">
        <span className="text-small text-muted">{title}</span>
        <span className="text-small text-faint">{`${count} of ${most}`}</span>
      </div>
      {children}
    </div>
  );
}

function overLimits(labels: Record<string, string>, tags: string[], key: string, value: string, tag: string, limits: Limits): string | undefined {
  if (key.length > limits.key) return `A key is at most ${limits.key} characters`;
  if (value.length > limits.value) return `A value is at most ${limits.value} characters`;
  if (tag.length > limits.tag) return `A tag is at most ${limits.tag} characters`;
  if (Object.keys(labels).length > limits.labels) return `At most ${limits.labels} labels`;
  if (tags.length > limits.tags) return `At most ${limits.tags} tags`;
  if (Object.keys(labels).some((name) => name.length > limits.key)) return `A key is at most ${limits.key} characters`;
  if (Object.values(labels).some((now) => now.length > limits.value)) return `A value is at most ${limits.value} characters`;
  if (tags.some((word) => word.length > limits.tag)) return `A tag is at most ${limits.tag} characters`;
  return undefined;
}

export function LabelsField({
  labels,
  tags,
  set,
  limits,
}: {
  labels: Record<string, string>;
  tags: string[];
  set: (next: { labels: Record<string, string>; tags: string[] }) => void;
  limits: Limits;
}) {
  const [key, setKey] = useState("");
  const [value, setValue] = useState("");
  const [tag, setTag] = useState("");
  const [full, setFull] = useState<string | undefined>();
  const keyField = useRef<HTMLInputElement>(null);
  const box = useRef<HTMLDivElement>(null);

  const wrong = overLimits(labels, tags, key, value, tag, limits) ?? full;
  const count = Object.keys(labels).length;

  const addLabel = () => {
    const name = key.trim();
    if (name === "" || name.length > limits.key || value.length > limits.value) return;
    if (!(name in labels) && count >= limits.labels) {
      setFull(`At most ${limits.labels} labels`);
      return;
    }
    setFull(undefined);
    set({ labels: { ...labels, [name]: value }, tags });
    setKey("");
    setValue("");
    keyField.current?.focus();
  };

  const addTags = (words: string[]) => {
    const fresh = words.map((word) => word.trim()).filter((word, at, all) => word !== "" && !tags.includes(word) && all.indexOf(word) === at);
    if (fresh.some((word) => word.length > limits.tag)) return;
    if (tags.length + fresh.length > limits.tags) {
      setFull(`At most ${limits.tags} tags`);
      return;
    }
    setFull(undefined);
    if (fresh.length > 0) set({ labels, tags: [...tags, ...fresh] });
    setTag("");
  };

  return (
    <div ref={box} className="flex flex-col gap-m">
      <Part title="Labels" count={count} most={limits.labels}>
        {count > 0 && (
          <div className="flex flex-wrap gap-xs">
            {Object.entries(labels).map(([name, now]) => (
              <Chip
                key={name}
                removeLabel={`Remove ${name}`}
                remove={() => {
                  const rest = { ...labels };
                  delete rest[name];
                  setFull(undefined);
                  set({ labels: rest, tags });
                }}
              >{`${name}=${now}`}</Chip>
            ))}
          </div>
        )}
        <div className="flex items-end gap-s">
          <TextField
            label="Key"
            holds={key}
            className="flex-1"
            inputRef={keyField}
            set={(typed) => {
              const cut = typed.indexOf("=");
              if (cut < 0) {
                setKey(typed);
                return;
              }
              setKey(typed.slice(0, cut));
              setValue(typed.slice(cut + 1));
              box.current?.querySelectorAll<HTMLInputElement>("input")[1]?.focus();
            }}
            onKeyDown={(event) => {
              if (event.key !== "Enter" || event.metaKey || event.ctrlKey) return;
              event.preventDefault();
              box.current?.querySelectorAll<HTMLInputElement>("input")[1]?.focus();
            }}
            mono
            example="team"
          />
          <TextField label="Value" holds={value} className="flex-1" set={setValue} mono example="storage" submit={addLabel} />
          <div className="pb-hair">
            <Button size="small" does={addLabel} off={key === "" && "Type a key first"}>
              Add label
            </Button>
          </div>
        </div>
      </Part>
      <Part title="Tags" count={tags.length} most={limits.tags}>
        {tags.length > 0 && (
          <div className="flex flex-wrap gap-xs">
            {tags.map((word) => (
              <Chip
                key={word}
                removeLabel={`Remove ${word}`}
                remove={() => {
                  setFull(undefined);
                  set({ labels, tags: tags.filter((other) => other !== word) });
                }}
              >
                {word}
              </Chip>
            ))}
          </div>
        )}
        <div className="flex items-end gap-s">
          <TextField
            label="Tag"
            holds={tag}
            className="flex-1"
            set={(typed) => {
              if (/[,\s]/.test(typed)) addTags(typed.split(/[,\s]+/));
              else setTag(typed);
            }}
            mono
            example="production"
            submit={() => addTags([tag])}
          />
          <div className="pb-hair">
            <Button size="small" does={() => addTags([tag])} off={tag === "" && "Type a tag first"}>
              Add tag
            </Button>
          </div>
        </div>
      </Part>
      {wrong && <p className="text-small text-danger">{wrong}</p>}
    </div>
  );
}
