<script lang="ts">
  import { PORTRAITS, type BotMotion } from "../lib/avatars";

  type World = { light: string; base: string; deep: string; glow: string; eye: string; scale: number };

  const WORLDS: World[] = [
    { light: "#ffffff", base: "#ced7e4", deep: "#66758f", glow: "#c9d7ee", eye: "#141c2b", scale: 1.12 },
    { light: "#8fb6ff", base: "#3f68e0", deep: "#142566", glow: "#6f97ff", eye: "#ffffff", scale: 1 },
    { light: "#ffb59c", base: "#d9553f", deep: "#5c1420", glow: "#ff8068", eye: "#fff3ea", scale: 1 },
    { light: "#fff0c2", base: "#e9b45c", deep: "#7f4a16", glow: "#ffcf7d", eye: "#3a1d08", scale: 0.8 },
    { light: "#ffffff", base: "#9fdcf5", deep: "#2f6f9e", glow: "#a8e6ff", eye: "#0d3350", scale: 0.86 },
    { light: "#efc4ff", base: "#9a5cf0", deep: "#2f1272", glow: "#c08bff", eye: "#ffffff", scale: 0.92 },
    { light: "#a5f3e6", base: "#1f9fa3", deep: "#0a3b4f", glow: "#5fe0d3", eye: "#ffffff", scale: 1.06 },
    { light: "#fff3b8", base: "#ff9a3c", deep: "#d8431f", glow: "#ffad4d", eye: "#5a1405", scale: 0.82 },
    { light: "#2c3a58", base: "#111827", deep: "#04070d", glow: "#dbe8ff", eye: "#ffffff", scale: 0.86 },
  ];

  let {
    index = 0,
    size = 32,
    motion = "idle",
  }: { index?: number; size?: number; motion?: BotMotion } = $props();

  const slot = $derived(index % PORTRAITS);
  const sheet = $derived(Math.floor(index / PORTRAITS));
  const world = $derived(WORLDS[slot]);
  const id = Math.random().toString(36).slice(2);
  const delay = $derived(`${-((index * 1.7) % 7)}s`);
  const busy = $derived(motion === "thinking" || motion === "working");
  const resting = $derived(motion === "idle" || motion === "done");
  /** Resting bots act in short bursts, since an endless SVG animation repaints on every frame. */
  let act = $state<"" | "cheer" | "blink" | "glance" | "spin">("");

  $effect(() => {
    if (!resting) return;
    act = motion === "done" ? "cheer" : "";
    let timer: ReturnType<typeof setTimeout>;
    const next = () => {
      act = "";
      timer = setTimeout(() => {
        const roll = Math.random();
        act = roll < 0.6 ? "blink" : roll < 0.8 ? "glance" : "spin";
        timer = setTimeout(next, 3200);
      }, 1200 + Math.random() * 4200);
    };
    timer = setTimeout(next, 2800);
    return () => {
      clearTimeout(timer);
      act = "";
    };
  });

  const hasMoon = $derived(slot === 1 || slot === 2 || busy);
</script>

{#snippet surface()}
  {#if slot === 0}
    <g fill="#8593ab" opacity="0.55">
      <circle cx="-22" cy="-8" r="5" /><circle cx="-9" cy="13" r="6.5" /><circle cx="6" cy="-15" r="4" />
      <circle cx="17" cy="9" r="4.5" /><circle cx="25" cy="-7" r="3" /><circle cx="-25" cy="9" r="2.4" />
    </g>
    <g fill="none" stroke="#fff" stroke-width="0.9" opacity="0.6">
      <path d="M-26.5 -5.5 A5 5 0 0 0 -17.4 -6" /><path d="M-15 15.5 A6.5 6.5 0 0 0 -3 15.4" /><path d="M13 11 A4.5 4.5 0 0 0 21.2 10.6" />
    </g>
  {:else if slot === 1}
    <g fill="none" stroke-linecap="butt">
      <path d="M-32 -13 Q-24 -16 -16 -13 T0 -13 T16 -13 T32 -13" stroke="#a7c6ff" stroke-width="3" opacity="0.5" />
      <path d="M-32 5 Q-24 1 -16 5 T0 5 T16 5 T32 5" stroke="#1b3390" stroke-width="5" opacity="0.55" />
      <path d="M-32 14 Q-24 17 -16 14 T0 14 T16 14 T32 14" stroke="#7fa6ff" stroke-width="2.4" opacity="0.6" />
    </g>
    <ellipse cx="14" cy="9" rx="6" ry="3" fill="#d5e4ff" opacity="0.8" />
  {:else if slot === 2}
    <g fill="#8a2430" opacity="0.6">
      <path d="M-30 -4 Q-20 -12 -8 -6 Q-2 -2 -10 1 Q-22 4 -30 -4 Z" /><path d="M2 10 Q12 4 26 9 Q28 14 16 15 Q4 16 2 10 Z" /><path d="M6 -14 Q14 -18 22 -13 Q16 -9 6 -14 Z" />
    </g>
    <path d="M-32 -19 Q-16 -14 0 -18 T32 -19 V-24 H-32 Z" fill="#fff1e6" opacity="0.85" />
  {:else if slot === 3}
    <rect x="-32" y="-15" width="64" height="4" fill="#fff3cf" opacity="0.6" />
    <rect x="-32" y="1" width="64" height="5" fill="#b8742a" opacity="0.45" />
    <rect x="-32" y="11" width="64" height="3" fill="#ffe3a1" opacity="0.6" />
    <ellipse cx="-12" cy="-6" rx="7" ry="1.6" fill="#a86422" opacity="0.5" /><ellipse cx="18" cy="8.5" rx="6" ry="1.6" fill="#fff3cf" opacity="0.8" />
  {:else if slot === 4}
    <g fill="#fff" opacity="0.6">
      <path d="M-28 -12 L-18 -16 L-12 -8 L-20 -3 Z" /><path d="M2 8 L12 5 L18 13 L8 18 Z" /><path d="M16 -14 L26 -10 L20 -4 Z" />
    </g>
    <path d="M-32 6 L-22 9 L-14 5 L-6 12 L2 8 M12 5 L20 1 L32 6 M-12 -8 L-2 -12 L6 -8 L16 -14" stroke="#4f9cc6" stroke-width="1.1" fill="none" opacity="0.7" />
  {:else if slot === 5}
    <g fill="none" stroke-linecap="round">
      <path d="M-32 -6 Q-20 -18 -6 -8 T20 -10 T32 -6" stroke="#ff9ddb" stroke-width="5" opacity="0.55" />
      <path d="M-32 10 Q-18 2 -4 11 T18 9 T32 10" stroke="#6fd0ff" stroke-width="4" opacity="0.5" />
    </g>
    <g fill="#fff"><circle cx="-20" cy="2" r="1" /><circle cx="-8" cy="-15" r="0.9" /><circle cx="8" cy="16" r="1.1" /><circle cx="24" cy="1" r="0.9" /></g>
  {:else if slot === 6}
    <g fill="#c9f29b" opacity="0.85">
      <path d="M-28 -10 Q-20 -18 -11 -13 Q-7 -8 -14 -5 Q-16 1 -22 -2 Q-30 -4 -28 -10 Z" /><path d="M-8 9 Q0 4 7 9 Q8 15 0 18 Q-8 16 -8 9 Z" /><path d="M10 -9 Q20 -15 26 -7 Q24 0 17 -1 Q9 -2 10 -9 Z" />
    </g>
    <path d="M-32 5 Q-22 1 -12 5 M4 -15 Q12 -19 20 -15 M10 12 Q20 8 30 12" stroke="#fff" stroke-width="2.6" fill="none" stroke-linecap="round" opacity="0.28" />
  {:else if slot === 7}
    <g fill="#fff4b0" opacity="0.55">
      <circle cx="-22" cy="-6" r="6" /><circle cx="-6" cy="12" r="7" /><circle cx="8" cy="-12" r="6" /><circle cx="22" cy="6" r="6.5" />
    </g>
    <path d="M-30 12 Q-20 6 -14 14 M10 2 Q18 -4 26 -2" stroke="#e2451c" stroke-width="2" fill="none" opacity="0.5" stroke-linecap="round" />
  {:else}
    <path d="M-32 10 Q-16 2 0 10 T32 10" stroke="#5f7fc4" stroke-width="2" fill="none" opacity="0.45" />
    <path d="M-32 -10 Q-16 -16 0 -10 T32 -10" stroke="#5f7fc4" stroke-width="1.4" fill="none" opacity="0.35" />
  {/if}
{/snippet}

<span class="avatar {motion} {act}" style:--size="{size}px" style:--glow={world.glow} style:--delay={delay} aria-hidden="true">
  <svg viewBox="-32 -32 64 64" width={size} height={size}>
    <defs>
      <clipPath id="disc-{id}"><circle r="22" /></clipPath>
      <radialGradient id="body-{id}" cx="0.34" cy="0.28" r="0.82">
        <stop offset="0" stop-color={world.light} />
        <stop offset="0.45" stop-color={world.base} />
        <stop offset="1" stop-color={world.deep} />
      </radialGradient>
      <radialGradient id="shade-{id}" cx="0.36" cy="0.3" r="0.78">
        <stop offset="0.45" stop-color={world.deep} stop-opacity="0" />
        <stop offset="1" stop-color={world.deep} stop-opacity="0.92" />
      </radialGradient>
      <radialGradient id="glow-{id}">
        <stop offset="0.55" stop-color={world.glow} stop-opacity={slot === 8 ? 0.75 : 0.42} />
        <stop offset="1" stop-color={world.glow} stop-opacity="0" />
      </radialGradient>
      <linearGradient id="tail-{id}" x1="0" y1="1" x2="1" y2="0">
        <stop offset="0.1" stop-color={world.glow} stop-opacity="0.85" />
        <stop offset="1" stop-color={world.glow} stop-opacity="0" />
      </linearGradient>
    </defs>

    <circle class="glow" r="31" fill="url(#glow-{id})" />
    <circle class="wave" r="22" />
    <circle class="wave late" r="22" />

    {#if slot === 7}
      <g class="rays" fill="#ffb04a">
        {#each { length: 12 } as _, i (i)}
          <path d="M-3 -20.5 Q0 {i % 2 ? -27 : -31} 3 -20.5 Z" transform="rotate({i * 30})" />
        {/each}
      </g>
    {:else if slot === 8}
      <g class="rays" fill="#e6eeff" opacity="0.85">
        {#each { length: 8 } as _, i (i)}
          <path d="M-1.4 -18 L0 {i % 2 ? -25 : -31} L1.4 -18 Z" transform="rotate({i * 45 + 20})" />
        {/each}
      </g>
    {:else if slot === 4}
      <g class="tail" fill="url(#tail-{id})">
        <path d="M-13 -13 Q8 -20 31 -31 Q20 -8 13 13 Z" />
      </g>
    {:else if slot === 3}
      <g transform="rotate(-16)" fill="none">
        <path d="M-28 4 A28 8.5 0 0 1 28 4" stroke="#f7dca2" stroke-width="3.6" />
        <path d="M-23 4 A23 6 0 0 1 23 4" stroke="#b98443" stroke-width="1.6" />
      </g>
    {:else if slot === 5}
      <path d="M-30 0 A30 9 0 0 1 30 0" transform="rotate(28)" fill="none" stroke="#e3c4ff" stroke-width="1.3" opacity="0.8" />
    {/if}

    {#if hasMoon}<circle class="moon" r="3.4" />{/if}

    <g class="globe">
      <g transform="scale({world.scale})">
        <circle r="22" fill="url(#body-{id})" />
        <g clip-path="url(#disc-{id})">
          <g class="surface">
            {@render surface()}
            <g transform="translate(64)">{@render surface()}</g>
          </g>
          <circle r="22" fill="url(#shade-{id})" />
        </g>
        <ellipse cx="-9" cy="-14" rx="6" ry="3" transform="rotate(-34 -9 -14)" fill="#fff" opacity={slot === 8 ? 0.15 : 0.5} />
        {#if slot === 8}<circle r="21.4" fill="none" stroke="#f2f6ff" stroke-width="1.2" />{/if}
        <g class="gaze">
          <g class="eyes" fill={world.eye}>
            <rect x="-9.6" y="-6.5" width="6" height="11.5" rx="3" />
            <rect x="3.6" y="-6.5" width="6" height="11.5" rx="3" />
          </g>
          <g class="joy" fill="none" stroke={world.eye} stroke-width="3" stroke-linecap="round">
            <path d="M-10.4 1 Q-6.6 -6.5 -2.8 1" /><path d="M2.8 1 Q6.6 -6.5 10.4 1" />
          </g>
        </g>
      </g>
    </g>

    {#if slot === 3}
      <g transform="rotate(-16)" fill="none">
        <path d="M28 4 A28 8.5 0 0 1 -28 4" stroke="#ffe9b8" stroke-width="3.6" />
        <path d="M23 4 A23 6 0 0 1 -23 4" stroke="#c9924d" stroke-width="1.6" />
      </g>
    {:else if slot === 5}
      <path d="M30 0 A30 9 0 0 1 -30 0" transform="rotate(28)" fill="none" stroke="#f0dcff" stroke-width="1.5" />
    {/if}

    {#if hasMoon}<circle class="moon front" r="3.4" />{/if}
  </svg>
  {#if sheet > 0}
    <span class="sheet">{sheet + 1}</span>
  {/if}
</span>

<style>
  .avatar {
    position: relative;
    display: inline-grid;
    place-items: center;
    flex: none;
    width: var(--size);
    height: var(--size);
  }

  svg {
    display: block;
    overflow: visible;
    animation: float 6s ease-in-out var(--delay) infinite;
  }

  :global(.away) .avatar.idle :global(*) {
    animation-play-state: paused;
  }

  .eyes {
    transform-box: fill-box;
    transform-origin: 50% 50%;
  }

  .joy,
  .wave {
    opacity: 0;
  }

  .wave {
    fill: none;
    stroke: var(--glow);
    stroke-width: 1.6;
  }

  .moon {
    fill: #f4f7fc;
    stroke: rgba(10, 16, 28, 0.35);
    stroke-width: 0.6;
    offset-path: path("M-29 9 A30.4 9 -17 0 1 29 -9 A30.4 9 -17 0 1 -29 9");
    offset-rotate: 0deg;
    offset-distance: 0%;
  }

  .moon.front {
    opacity: 0;
  }

  .tail {
    transform-origin: 0 0;
  }

  .blink .eyes {
    animation: blink 0.5s linear;
  }

  .glance .gaze {
    animation: glance 2.4s var(--ease);
  }

  .spin .surface {
    animation: spin-surface 3s ease-in-out;
  }

  .spin .rays {
    animation: turn 3s ease-in-out;
  }

  .spin .moon {
    animation: orbit 3s ease-in-out;
  }

  .spin .moon.front {
    animation:
      orbit 3s ease-in-out,
      pass-front 3s ease-in-out;
  }

  .thinking .tail,
  .working .tail,
  .spin .tail {
    animation: flicker 1s ease-in-out 3;
  }

  .still svg,
  .still svg * {
    animation: none;
  }

  .thinking .surface {
    animation: spin-surface 5s linear infinite;
  }

  .thinking .gaze {
    animation: ponder 3.6s var(--ease) infinite;
  }

  .thinking .moon {
    animation: orbit 2.6s linear infinite;
  }

  .thinking .moon.front {
    animation:
      orbit 2.6s linear infinite,
      pass-front 2.6s linear infinite;
  }

  .working svg {
    animation: bob 0.9s ease-in-out infinite;
  }

  .working .surface {
    animation: spin-surface 1.8s linear infinite;
  }

  .working .gaze {
    animation: scan 1.3s ease-in-out infinite;
  }

  .working .moon {
    animation: orbit 1.1s linear infinite;
  }

  .working .moon.front {
    animation:
      orbit 1.1s linear infinite,
      pass-front 1.1s linear infinite;
  }

  .thinking .rays {
    animation: turn 8s linear infinite;
  }

  .working .rays {
    animation: turn 3s linear infinite;
  }

  .talking .globe {
    animation: speak 0.64s ease-in-out infinite;
  }

  .talking .eyes {
    animation: blink 2.8s linear infinite;
  }

  .talking .wave {
    animation: ripple 1.8s ease-out infinite;
  }

  .waiting .wave {
    stroke: var(--warn);
    stroke-width: 2.4;
    animation: ripple 1.8s ease-out infinite;
  }

  .talking .wave.late,
  .waiting .wave.late {
    animation-delay: 0.9s;
  }

  .waiting svg {
    animation: call 2.4s var(--ease) infinite;
  }

  .done svg {
    animation:
      hop 0.9s var(--ease),
      float 6s ease-in-out 0.9s infinite;
  }

  .done .wave {
    animation: ripple 1s ease-out;
  }

  .cheer .eyes {
    animation: hide 2.6s linear;
  }

  .cheer .joy {
    animation: show 2.6s linear;
  }

  .sheet {
    position: absolute;
    right: -2px;
    bottom: -2px;
    min-width: calc(var(--size) * 0.42);
    height: calc(var(--size) * 0.42);
    border-radius: 99px;
    background: var(--bg);
    color: var(--text);
    font-size: calc(var(--size) * 0.28);
    font-weight: 600;
    display: grid;
    place-items: center;
  }

  @keyframes float {
    50% {
      transform: translateY(-4%);
    }
  }

  @keyframes spin-surface {
    to {
      transform: translateX(-64px);
    }
  }

  @keyframes turn {
    to {
      transform: rotate(1turn);
    }
  }

  @keyframes flicker {
    50% {
      transform: scale(0.93) rotate(3deg);
      opacity: 0.8;
    }
  }

  @keyframes orbit {
    from {
      offset-distance: 0%;
    }
    to {
      offset-distance: 100%;
    }
  }

  @keyframes pass-front {
    0%,
    50% {
      opacity: 0;
    }
    50.01%,
    100% {
      opacity: 1;
    }
  }

  @keyframes blink {
    0%,
    84%,
    100% {
      transform: none;
    }
    92% {
      transform: scaleY(0.1);
    }
  }

  @keyframes glance {
    20%,
    42% {
      transform: translateX(-5px);
    }
    58%,
    80% {
      transform: translateX(5px);
    }
  }

  @keyframes ponder {
    0%,
    42%,
    100% {
      transform: translate(-4px, -4px);
    }
    50%,
    92% {
      transform: translate(4px, -4px);
    }
  }

  @keyframes scan {
    0%,
    100% {
      transform: translate(-4px, 2px);
    }
    50% {
      transform: translate(4px, 2px);
    }
  }

  @keyframes bob {
    50% {
      transform: translateY(-6%) scale(1.03);
    }
  }

  @keyframes speak {
    0%,
    100% {
      transform: none;
    }
    30% {
      transform: scale(1.06, 0.95);
    }
    65% {
      transform: scale(0.96, 1.05);
    }
  }

  @keyframes ripple {
    0% {
      transform: scale(0.95);
      opacity: 0.9;
    }
    100% {
      transform: scale(1.55);
      opacity: 0;
    }
  }

  @keyframes call {
    0%,
    45%,
    100% {
      transform: none;
    }
    10%,
    30% {
      transform: translateY(-14%) rotate(6deg);
    }
    20% {
      transform: translateY(0) rotate(-4deg);
    }
  }

  @keyframes hop {
    30% {
      transform: translateY(-26%) scale(0.96, 1.06);
    }
    60% {
      transform: translateY(0) scale(1.08, 0.92);
    }
    80% {
      transform: translateY(-6%);
    }
  }

  @keyframes hide {
    0%,
    100% {
      opacity: 0;
    }
  }

  @keyframes show {
    0%,
    100% {
      opacity: 1;
    }
  }
</style>
