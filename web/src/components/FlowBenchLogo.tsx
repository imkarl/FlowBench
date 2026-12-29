import { useId } from 'react';

interface FlowBenchLogoProps {
  className?: string;
  title?: string;
}

export function FlowBenchLogo({
  className = 'h-9 w-9',
  title = 'FlowBench Logo',
}: FlowBenchLogoProps) {
  const uid = useId().replace(/:/g, '');
  const bgId = `fb-bg-${uid}`;
  const glowId = `fb-glow-${uid}`;
  const rimId = `fb-rim-${uid}`;
  const topId = `fb-arc-top-${uid}`;
  const botId = `fb-arc-bot-${uid}`;
  const coreId = `fb-core-${uid}`;

  return (
    <svg
      xmlns="http://www.w3.org/2000/svg"
      viewBox="0 0 64 64"
      fill="none"
      role="img"
      aria-label={title}
      className={className}
    >
      <defs>
        <linearGradient id={bgId} x1="1" y1="1" x2="63" y2="63" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#141b3a" />
          <stop offset="52%" stopColor="#0a0f24" />
          <stop offset="100%" stopColor="#040713" />
        </linearGradient>
        <radialGradient
          id={glowId}
          cx="0"
          cy="0"
          r="1"
          gradientUnits="userSpaceOnUse"
          gradientTransform="translate(32 32) scale(38)"
        >
          <stop offset="0%" stopColor="#38bdf8" stopOpacity="0.28" />
          <stop offset="55%" stopColor="#6366f1" stopOpacity="0.1" />
          <stop offset="100%" stopColor="#020617" stopOpacity="0" />
        </radialGradient>
        <linearGradient id={rimId} x1="2" y1="2" x2="62" y2="62" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#67e8f9" stopOpacity="0.62" />
          <stop offset="50%" stopColor="#6366f1" stopOpacity="0.34" />
          <stop offset="100%" stopColor="#a855f7" stopOpacity="0.5" />
        </linearGradient>
        <linearGradient id={topId} x1="10" y1="30" x2="50" y2="18" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#38bdf8" stopOpacity="0.35" />
          <stop offset="45%" stopColor="#22d3ee" />
          <stop offset="100%" stopColor="#a5f3fc" />
        </linearGradient>
        <linearGradient id={botId} x1="54" y1="34" x2="14" y2="46" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#818cf8" stopOpacity="0.38" />
          <stop offset="45%" stopColor="#6366f1" />
          <stop offset="100%" stopColor="#38bdf8" />
        </linearGradient>
        <linearGradient id={coreId} x1="24" y1="24" x2="40" y2="40" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#a5f3fc" />
          <stop offset="50%" stopColor="#22d3ee" />
          <stop offset="100%" stopColor="#3b82f6" />
        </linearGradient>
      </defs>

      <rect x="1" y="1" width="62" height="62" rx="15" fill={`url(#${bgId})`} />
      <rect x="1" y="1" width="62" height="62" rx="15" fill={`url(#${glowId})`} />
      <rect
        x="1.75"
        y="1.75"
        width="60.5"
        height="60.5"
        rx="14.25"
        stroke={`url(#${rimId})`}
        strokeWidth="1.5"
      />

      <path
        d="M 10.01 32.77 A 22 22 0 0 1 51.05 21 A 3.8 3.8 0 0 1 44.47 24.8 A 16.9 16.9 0 0 0 12.51 32.68 A 1.25 1.25 0 0 1 10.01 32.77 Z"
        fill={`url(#${topId})`}
      />
      <path
        d="M 53.99 31.23 A 22 22 0 0 1 12.95 43 A 3.8 3.8 0 0 1 19.53 39.2 A 16.9 16.9 0 0 0 51.49 31.32 A 1.25 1.25 0 0 1 53.99 31.23 Z"
        fill={`url(#${botId})`}
      />
      <path d="M 32 23.6 L 40.4 32 L 32 40.4 L 23.6 32 Z" fill={`url(#${coreId})`} />
      <path d="M 32 27.6 L 36.4 32 L 32 36.4 L 27.6 32 Z" fill="#ecfeff" />
    </svg>
  );
}
