<script lang="ts">
  import { app } from "../lib/state.svelte";
  import type { Bot, Skill } from "../lib/types";
  import Icon from "./Icon.svelte";
  import EmptyHint from "./EmptyHint.svelte";
  import Skeleton from "./Skeleton.svelte";
  import SkillEditor from "./SkillEditor.svelte";

  let { bot }: { bot: Bot } = $props();

  let editing = $state<Skill | null>(null);

  $effect(() => {
    const id = bot.id;
    editing = null;
    void app.loadSkills(id);
  });

  const skills = $derived(app.skills[bot.id]);
  const autonomous = $derived(app.usesTools(bot.connection.provider));
</script>

<p class="note">
  Skills are Markdown how-tos. {bot.name} sees each skill’s name and description and
  {autonomous ? "reads the full text when a task needs it." : "gets the full text with every message."}
</p>

<button class="btn" onclick={() => (editing = { slug: "", name: "", description: "", body: "" })}>
  <Icon name="plus" size={14} /> New skill
</button>

<div class="skills">
  {#if skills === undefined}
    <Skeleton rows={3} avatar label="Loading skills" />
  {:else if skills.length === 0}
    <EmptyHint icon="spark" title="No skills yet">Write one for a task you repeat, like a weekly report or a cover letter checklist.</EmptyHint>
  {/if}
  {#each skills ?? [] as skill (skill.slug)}
    <button class="skill" onclick={() => (editing = { ...skill })}>
      <span class="s-icon"><Icon name="spark" size={14} /></span>
      <span class="s-text">
        <span class="s-name">{skill.name || skill.slug}</span>
        {#if skill.description}<span class="s-desc">{skill.description}</span>{/if}
      </span>
      <Icon name="chevron-right" size={14} />
    </button>
  {/each}
</div>

{#if editing}
  <SkillEditor {bot} skill={editing} onClose={() => (editing = null)} />
{/if}

<style>
  .skills {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .skill {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 10px 10px 10px 10px;
    border-radius: 12px;
    border: 1px solid var(--border);
    background: var(--surface);
    text-align: left;
    color: var(--faint);
    transition: border-color 0.15s;
  }

  .skill:hover {
    border-color: var(--border-strong);
    color: var(--muted);
  }

  .s-icon {
    display: grid;
    place-items: center;
    flex: none;
    width: 28px;
    height: 28px;
    border-radius: 8px;
    background: var(--accent-soft);
    color: var(--accent);
  }

  .s-text {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 1px;
  }

  .s-name {
    font-size: 13px;
    font-weight: 600;
    color: var(--text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .s-desc {
    font-size: 12px;
    line-height: 1.4;
    color: var(--muted);
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }
</style>
