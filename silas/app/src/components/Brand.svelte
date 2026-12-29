<script lang="ts">
  let {
    size = 28,
    live = false,
    tile = true,
    look = null,
  }: { size?: number; live?: boolean; tile?: boolean; look?: { x: number; y: number } | null } = $props();
  const id = Math.random().toString(36).slice(2);
</script>

<svg class="brand" class:live={live && !look} width={size} height={size} viewBox={tile ? "0 0 1024 1024" : "182 182 660 660"} aria-hidden="true">
  <defs>
    <linearGradient id="tile-{id}" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#26334d" />
      <stop offset="1" stop-color="#0b101a" />
    </linearGradient>
    <radialGradient id="glow-{id}" cx="0.5" cy="0.42" r="0.55">
      <stop offset="0" stop-color="#5f7aac" stop-opacity="0.5" />
      <stop offset="1" stop-color="#5f7aac" stop-opacity="0" />
    </radialGradient>
    <linearGradient id="edge-{id}" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#cbd5e3" stop-opacity="0.5" />
      <stop offset="0.45" stop-color="#cbd5e3" stop-opacity="0.06" />
    </linearGradient>
    <linearGradient id="moon-{id}" x1="0.2" y1="0" x2="0.75" y2="1">
      <stop offset="0" stop-color="#ffffff" />
      <stop offset="0.45" stop-color="#d5dde9" />
      <stop offset="1" stop-color="#8291ab" />
    </linearGradient>
    <linearGradient id="visor-{id}" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#0a0f18" />
      <stop offset="1" stop-color="#1b263a" />
    </linearGradient>
    <linearGradient id="eye-{id}" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#ffffff" />
      <stop offset="1" stop-color="#a9c4f2" />
    </linearGradient>
  </defs>
  {#if tile}
    <rect x="48" y="48" width="928" height="928" rx="216" fill="url(#tile-{id})" />
    <rect x="48" y="48" width="928" height="928" rx="216" fill="url(#glow-{id})" />
    <rect x="51" y="51" width="922" height="922" rx="213" fill="none" stroke="url(#edge-{id})" stroke-width="6" />
  {/if}
  <circle cx="512" cy="512" r="330" fill="url(#moon-{id})" />
  <path d="M722 257 A330 330 0 1 1 257 722 A372 372 0 0 0 722 257 Z" fill="#46587c" opacity="0.28" />
  <path d="M260 504 C260 398 366 356 512 356 C658 356 764 398 764 504 C764 616 658 662 512 662 C366 662 260 616 260 504 Z" fill="url(#visor-{id})" />
  <g class="eyes" style:transform={look ? `translate(${look.x * 62}px, ${look.y * 34}px)` : undefined}>
    <rect x="372" y="436" width="78" height="138" rx="39" fill="url(#eye-{id})" />
    <rect x="574" y="436" width="78" height="138" rx="39" fill="url(#eye-{id})" />
  </g>
</svg>

<style>
  .brand {
    flex: none;
    display: block;
  }

  .eyes {
    transition: transform 0.6s var(--ease);
  }

  .live .eyes {
    transform-box: fill-box;
    transform-origin: 50% 50%;
    animation: glance 8s var(--ease) infinite;
  }

  :global(.away) .live .eyes {
    animation-play-state: paused;
  }

  @keyframes glance {
    0%,
    28%,
    32%,
    52%,
    72%,
    94%,
    97%,
    100% {
      transform: none;
    }
    30%,
    95.5% {
      transform: scaleY(0.08);
    }
    55%,
    61% {
      transform: translateX(-46px);
    }
    64%,
    70% {
      transform: translateX(46px);
    }
  }
</style>
