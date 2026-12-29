import type { ReactNode } from 'react';
import type { ProxyConfig, ProxyMode } from '../types';
import { Field, SettingRow } from './ui';

interface ProxyConfigEditorProps {
  title: string;
  /** null follows the global setting; only possible with `inheritable`. */
  value: ProxyConfig | null;
  onChange: (next: ProxyConfig | null) => void;
  inheritable?: boolean;
  description?: ReactNode;
}

const INHERIT = 'inherit';

const FIELDS: Array<{
  key: 'http_proxy' | 'https_proxy' | 'all_proxy' | 'no_proxy';
  label: string;
  placeholder: string;
}> = [
  { key: 'http_proxy', label: 'HTTP 代理', placeholder: 'http://127.0.0.1:7890' },
  { key: 'https_proxy', label: 'HTTPS 代理', placeholder: '留空则与 HTTP 相同' },
  { key: 'all_proxy', label: 'SOCKS 代理', placeholder: 'socks5://127.0.0.1:7891' },
  { key: 'no_proxy', label: '不走代理的地址', placeholder: '*.local,192.168.0.0/16' },
];

export function ProxyConfigEditor({
  title,
  value,
  onChange,
  inheritable = false,
  description,
}: ProxyConfigEditorProps) {
  return (
    <div>
      <SettingRow title={title} description={description}>
        <select
          aria-label={`${title}代理方式`}
          value={value?.mode ?? INHERIT}
          onChange={(e) =>
            onChange(
              e.target.value === INHERIT
                ? null
                : { ...value, mode: e.target.value as ProxyMode },
            )
          }
          className="fb-select w-auto"
        >
          {inheritable && <option value={INHERIT}>跟随默认</option>}
          <option value="system">系统代理</option>
          <option value="custom">自定义代理</option>
          <option value="direct">直接连接</option>
        </select>
      </SettingRow>
      {value?.mode === 'custom' && (
        <div className="grid gap-3 pb-4 sm:grid-cols-2">
          {FIELDS.map((field) => (
            <Field key={field.key} label={field.label}>
              <input
                aria-label={`${title} ${field.label}`}
                value={value[field.key] ?? ''}
                onChange={(e) => onChange({ ...value, [field.key]: e.target.value || null })}
                placeholder={field.placeholder}
                className="fb-input"
              />
            </Field>
          ))}
        </div>
      )}
    </div>
  );
}
