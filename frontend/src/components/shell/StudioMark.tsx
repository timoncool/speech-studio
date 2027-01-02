export default function StudioMark({ size, className }: { size: number; className?: string }) {
  return (
    <svg aria-hidden="true" focusable="false" width={size} height={size} viewBox="0 0 32 32" className={className}>
      <rect width="32" height="32" rx="8" fill="var(--color-bg)" />
      <rect x=".5" y=".5" width="31" height="31" rx="7.5" fill="none" stroke="var(--color-border)" />
      <g transform="translate(4.5 4.5) scale(.96)" fill="none" stroke="var(--color-accent)" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round">
        <path d="M8.8 20v-4.1l1.9.2a2.3 2.3 0 0 0 2.164-2.1V8.3A5.37 5.37 0 0 0 2 8.25c0 2.8.656 3.054 1 4.55a5.77 5.77 0 0 1 .029 2.758L2 20"/>
        <g stroke="var(--color-accent-2)">
          <path d="M19.8 17.8a7.5 7.5 0 0 0 .003-10.603"/>
          <path d="M17 15a3.5 3.5 0 0 0-.025-4.975"/>
        </g>
      </g>
    </svg>
  );
}
