import { useState } from 'react';

interface ListInputProps {
  label: string;
  value: string[];
  onChange: (next: string[]) => void;
  separator: 'comma' | 'space';
  placeholder?: string;
  className?: string;
}

function parse(text: string, separator: ListInputProps['separator']): string[] {
  return text
    .split(separator === 'comma' ? /[,，]/ : /\s+/)
    .map((s) => s.trim())
    .filter(Boolean);
}

/** Edits a list as text. Keeps what was typed, so a trailing separator is not swallowed. */
export function ListInput({
  label,
  value,
  onChange,
  separator,
  placeholder,
  className = 'fb-input',
}: ListInputProps) {
  const joined = value.join(separator === 'comma' ? ', ' : ' ');
  const [text, setText] = useState(joined);
  const inSync = JSON.stringify(parse(text, separator)) === JSON.stringify(value);
  return (
    <input
      aria-label={label}
      value={inSync ? text : joined}
      onChange={(e) => {
        setText(e.target.value);
        onChange(parse(e.target.value, separator));
      }}
      placeholder={placeholder}
      className={className}
    />
  );
}
