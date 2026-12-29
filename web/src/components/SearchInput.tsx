import { useLayoutEffect, useRef, useState } from 'react';
import { Search, X } from 'lucide-react';

interface SearchInputProps {
  label: string;
  placeholder: string;
  value: string;
  onChange: (value: string) => void;
}

/**
 * Keeps the text being typed itself, because `value` may come from the URL: the router applies
 * that late, and a controlled input reset to its old value drops characters and breaks IME input.
 * Text still being composed (pinyin, kana, …) is reported only once it is confirmed.
 */
export function SearchInput({ label, placeholder, value, onChange }: SearchInputProps) {
  const [draft, setDraft] = useState(value);
  const reported = useRef(value);
  const composing = useRef(false);

  // Only a change made elsewhere, such as following a link, replaces what the user typed.
  useLayoutEffect(() => {
    if (value === reported.current) return;
    reported.current = value;
    setDraft(value);
  }, [value]);

  const update = (next: string) => {
    setDraft(next);
    if (composing.current || next === reported.current) return;
    reported.current = next;
    onChange(next);
  };

  return (
    <div className="relative min-w-0 flex-1 sm:w-56 sm:flex-none">
      <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-faint" />
      <input
        type="text"
        aria-label={label}
        value={draft}
        onChange={(e) => update(e.target.value)}
        onCompositionStart={() => {
          composing.current = true;
        }}
        onCompositionEnd={(e) => {
          composing.current = false;
          update(e.currentTarget.value);
        }}
        placeholder={placeholder}
        className="fb-input h-8 pl-8 pr-8"
      />
      {draft && (
        <button
          type="button"
          aria-label="清除搜索"
          onClick={() => update('')}
          className="absolute right-2 top-1/2 -translate-y-1/2 p-0.5 text-faint hover:text-fg"
        >
          <X className="h-3.5 w-3.5" />
        </button>
      )}
    </div>
  );
}
